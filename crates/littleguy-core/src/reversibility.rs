//! Write reversibility in shadow (ADR `write-reversibility-in-shadow`).
//!
//! Under `[reversibility] mode = "shadow"`, the engine records the class of
//! each tool call and counts what the policy table and the pivot rule of
//! `Enforce` would do. No decision changes. This kernel turns the counters
//! of the assistant into the numbers that an owner reads: how many calls
//! ran, and how many of them `Enforce` would have stopped, by cell and by
//! rule.
//!
//! The counts are disjoint in the engine: a gated call adds to at most one
//! of `would_ask`, `would_deny`, `pivot_asks`, `speculative_refusals`,
//! `receiver_refusals` and `pending_gates`. So their sum is the number of
//! calls that `Enforce` would have stopped.

use autumn_harvest_agent::reversibility::{BasisCells, CellCounts, RevCounters, UnknownCounts};

/// The share `part` of `whole` in parts per thousand, rounded down.
///
/// A share is 0 with no call, and 1000 when the part holds each call or
/// more. The counts saturate, so a part can pass the whole. The product
/// runs in `u128`, so it never overflows.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the Verus mirror needs plain casts, and a quotient below 1000 fits a u64"
)]
pub const fn per_mille(part: u64, whole: u64) -> u64 {
    // mirror-begin per_mille
    if whole == 0 {
        0
    } else if part >= whole {
        1000
    } else {
        ((part as u128) * 1000 / (whole as u128)) as u64
    }
    // mirror-end per_mille
}

/// One cell of the policy table: the scope of the call and its class.
pub type Cell = (&'static str, &'static str);

/// The ten cells of `counts`, in the order of the engine table, beside
/// their counts.
#[must_use]
pub const fn cells(counts: &CellCounts) -> [(Cell, u64); 10] {
    [
        (("read-only", "clean"), counts.read_only_clean),
        (("internal", "clean"), counts.internal_clean),
        (("write", "clean"), counts.write_clean),
        (("external", "clean"), counts.external_clean),
        (("internal", "residue"), counts.internal_residue),
        (("write", "residue"), counts.write_residue),
        (("external", "residue"), counts.external_residue),
        (("internal", "irreversible"), counts.internal_irreversible),
        (("write", "irreversible"), counts.write_irreversible),
        (("external", "irreversible"), counts.external_irreversible),
    ]
}

/// The sum of each count of `counts`. It stops at the top of a `u64`.
#[must_use]
pub fn total(counts: &CellCounts) -> u64 {
    cells(counts)
        .iter()
        .fold(0, |sum, (_, count)| sum.saturating_add(*count))
}

/// The sum of each cell of each basis of `cells`.
#[must_use]
pub fn calls(cells: &BasisCells) -> u64 {
    [
        &cells.harness_verified,
        &cells.capability_derived,
        &cells.probed,
        &cells.declared,
    ]
    .into_iter()
    .fold(0, |sum, counts| sum.saturating_add(total(counts)))
}

/// The cells of `counts` that hold a call, in table order.
fn held(counts: &CellCounts) -> Vec<(Cell, u64)> {
    cells(counts)
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect()
}

/// The causes of the unknown outcomes that hold one, in engine order.
fn causes(unknown: &UnknownCounts) -> Vec<(&'static str, u64)> {
    [
        ("timeout", unknown.timeout),
        ("tool error", unknown.tool_error),
        ("rerun", unknown.rerun),
        ("interrupted", unknown.interrupted),
        ("other", unknown.other),
    ]
    .into_iter()
    .filter(|(_, count)| *count > 0)
    .collect()
}

/// What the owner reads of the counters of the assistant.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tally {
    /// The calls that the engine classed.
    pub calls: u64,
    /// The calls that ran while a person watched.
    pub attended: u64,
    /// The calls that `Enforce` would have stopped: the sum of the
    /// disjoint counts below.
    pub stopped: u64,
    /// `stopped` as a share of `calls`, in parts per thousand.
    pub stopped_per_mille: u64,
    /// The cells where the table would ask while the app allows.
    pub would_ask: Vec<(Cell, u64)>,
    /// The cells where the table would deny while the app does not.
    pub would_deny: Vec<(Cell, u64)>,
    /// The calls that only the pivot rule would ask for.
    pub pivot_asks: u64,
    /// The calls that only another rule would refuse or hold: a
    /// speculative run, the receiver rule of a read-only mandate, or the
    /// pending gate.
    pub other_rules: u64,
    /// The units that the runs opened.
    pub units: u64,
    /// The violations that the runs saw.
    pub violations: u64,
    /// The unknown outcomes by cause.
    pub unknown: Vec<(&'static str, u64)>,
    /// The ops that started under `Shadow`.
    pub shadow_starts: u64,
    /// The ops that started under `Enforce`.
    pub enforce_starts: u64,
}

impl Tally {
    /// The tally of `counters`.
    #[must_use]
    pub fn of(counters: &RevCounters) -> Self {
        let calls = calls(&counters.calls);
        let other_rules = counters
            .speculative_refusals
            .saturating_add(counters.receiver_refusals)
            .saturating_add(counters.pending_gates);
        let stopped = total(&counters.would_ask)
            .saturating_add(total(&counters.would_deny))
            .saturating_add(counters.pivot_asks)
            .saturating_add(other_rules);
        Self {
            calls,
            attended: self::calls(&counters.attended_calls),
            stopped,
            stopped_per_mille: per_mille(stopped, calls),
            would_ask: held(&counters.would_ask),
            would_deny: held(&counters.would_deny),
            pivot_asks: counters.pivot_asks,
            other_rules,
            units: counters.units,
            violations: counters.violations,
            unknown: causes(&counters.unknown),
            shadow_starts: counters.shadow_starts,
            enforce_starts: counters.enforce_starts,
        }
    }

    /// A share in parts per thousand as a percent with one decimal, such
    /// as `12.5%`.
    #[must_use]
    pub fn percent(per_mille: u64) -> String {
        format!("{}.{}%", per_mille / 10, per_mille % 10)
    }

    /// One line that says what `Enforce` did, or would do, to the calls so
    /// far. The starts say which: the counters stay over a change of the
    /// mode, so the mode of now does not (issue #659).
    #[must_use]
    pub fn headline(&self) -> String {
        if self.calls == 0 {
            return String::from("no tool call has counted yet");
        }
        format!(
            "{} of {} calls {} under enforce ({})",
            self.stopped,
            self.calls,
            match (self.shadow_starts, self.enforce_starts) {
                (_, 0) => "would have stopped",
                (0, _) => "stopped",
                _ => "stopped or would have stopped",
            },
            Self::percent(self.stopped_per_mille)
        )
    }

    /// Whether [`PIVOT_LIMIT`] applies: the pivot rule counted a call, and
    /// some ops ran in shadow. An op in enforce keeps its undo.
    #[must_use]
    pub const fn over_counts_pivots(&self) -> bool {
        self.pivot_asks > 0 && self.shadow_starts > 0
    }

    /// The ops behind the counts, by the mode that they started in, such as
    /// `2 ops in shadow and 3 ops in enforce`.
    #[must_use]
    pub fn ops(&self) -> String {
        let (shadow, enforce) = (self.shadow_starts, self.enforce_starts);
        match (shadow, enforce) {
            (_, 0) => format!("{shadow} ops in shadow"),
            (0, _) => format!("{enforce} ops in enforce"),
            _ => format!("{shadow} ops in shadow and {enforce} ops in enforce"),
        }
    }
}

/// The line for counts that no op adds to now, because the mode is `off`.
pub const OLD_COUNTS: &str =
    "the mode is off: these counts are from earlier ops, and no new call counts";

/// The limit of the count of the pivot rule. A shadow run keeps no undo, so
/// the engine counts a write as final though its tool can take it back (ADR
/// `a-note-takes-back-its-own-write`).
pub const PIVOT_LIMIT: &str = "the pivot asks can be too many: shadow keeps no undo, so it also \
     counts a call after a write that enforce could take back";

/// A cell as the owner reads it, such as `write, irreversible`.
#[must_use]
pub fn cell_name((scope, class): Cell) -> String {
    format!("{scope}, {class}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_a_whole_number_of_parts_per_thousand() {
        assert_eq!(per_mille(0, 0), 0);
        assert_eq!(per_mille(5, 0), 0);
        assert_eq!(per_mille(0, 7), 0);
        assert_eq!(per_mille(1, 8), 125);
        assert_eq!(per_mille(2, 3), 666);
        assert_eq!(per_mille(7, 7), 1000);
        assert_eq!(per_mille(9, 7), 1000, "a saturated part caps at the whole");
        assert_eq!(per_mille(u64::MAX - 1, u64::MAX), 999, "no overflow");
        assert_eq!(per_mille(1, u64::MAX), 0);
    }

    #[test]
    fn empty_counters_have_no_call_and_say_so() {
        let tally = Tally::of(&RevCounters::default());
        assert_eq!(tally, Tally::default());
        assert_eq!(tally.headline(), "no tool call has counted yet");
    }

    #[test]
    fn the_tally_adds_each_basis_and_each_disjoint_rule() {
        let mut counters = RevCounters::default();
        counters.calls.declared.write_irreversible = 3;
        counters.calls.harness_verified.internal_clean = 4;
        counters.calls.probed.read_only_clean = 1;
        counters.attended_calls.declared.write_irreversible = 2;
        counters.would_ask.write_irreversible = 2;
        counters.would_deny.external_irreversible = 1;
        counters.pivot_asks = 1;
        counters.speculative_refusals = 1;
        counters.pending_gates = 1;
        counters.units = 5;
        counters.unknown.rerun = 2;
        counters.unknown.timeout = 1;
        counters.shadow_starts = 4;

        let tally = Tally::of(&counters);
        assert_eq!(tally.calls, 8);
        assert_eq!(tally.attended, 2);
        assert_eq!(tally.stopped, 6);
        assert_eq!(tally.stopped_per_mille, 750);
        assert_eq!(tally.would_ask, [(("write", "irreversible"), 2)]);
        assert_eq!(tally.would_deny, [(("external", "irreversible"), 1)]);
        assert_eq!(tally.pivot_asks, 1);
        assert_eq!(tally.other_rules, 2);
        assert_eq!(tally.units, 5);
        assert_eq!(tally.unknown, [("timeout", 1), ("rerun", 2)]);
        assert_eq!(tally.shadow_starts, 4);
        assert_eq!(
            tally.headline(),
            "6 of 8 calls would have stopped under enforce (75.0%)"
        );
    }

    /// Issue #659: the counts of `enforce` do not read as a forecast.
    #[test]
    fn the_words_follow_the_mode_of_the_ops() {
        let words = |shadow, enforce| {
            let mut counters = RevCounters::default();
            counters.calls.declared.write_irreversible = 4;
            counters.would_ask.write_irreversible = 1;
            counters.shadow_starts = shadow;
            counters.enforce_starts = enforce;
            let tally = Tally::of(&counters);
            format!("{}, {}", tally.headline(), tally.ops())
        };
        assert_eq!(
            words(2, 0),
            "1 of 4 calls would have stopped under enforce (25.0%), 2 ops in shadow"
        );
        assert_eq!(
            words(0, 3),
            "1 of 4 calls stopped under enforce (25.0%), 3 ops in enforce"
        );
        assert_eq!(
            words(2, 3),
            "1 of 4 calls stopped or would have stopped under enforce (25.0%), \
             2 ops in shadow and 3 ops in enforce"
        );
    }

    #[test]
    fn saturated_counts_stop_at_the_top_and_cap_the_share() {
        let mut counters = RevCounters::default();
        counters.calls.declared.write_irreversible = u64::MAX;
        counters.calls.declared.write_clean = 1;
        counters.would_ask.write_irreversible = u64::MAX;
        counters.pivot_asks = 1;
        let tally = Tally::of(&counters);
        assert_eq!(tally.calls, u64::MAX);
        assert_eq!(tally.stopped, u64::MAX);
        assert_eq!(tally.stopped_per_mille, 1000);
    }

    #[test]
    fn a_percent_has_one_decimal() {
        assert_eq!(Tally::percent(0), "0.0%");
        assert_eq!(Tally::percent(125), "12.5%");
        assert_eq!(Tally::percent(1000), "100.0%");
    }

    #[test]
    fn a_cell_reads_as_scope_then_class() {
        assert_eq!(cell_name(("write", "irreversible")), "write, irreversible");
    }

    #[test]
    fn the_cells_follow_the_engine_table() {
        let counts = CellCounts::default();
        let names: Vec<String> = cells(&counts)
            .into_iter()
            .map(|(cell, _)| cell_name(cell))
            .collect();
        assert_eq!(names.len(), 10);
        assert_eq!(names[0], "read-only, clean");
        assert_eq!(names[9], "external, irreversible");
    }
}
