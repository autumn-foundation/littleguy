//! The default `cluster_at` keeps two procedures out of one merge
//! (issue #560).
//!
//! Each library holds 39 skills: 3 variants of each of 13 procedures. The
//! variants come from small random edits, over the tool catalog that every
//! skill shares. A cluster of `cluster_min` skills queues a merge, so a
//! cluster that mixes two procedures asks for a merge of two skills that do
//! different things.
//!
//! `assay.json` is the corpus of the assay in issue #560. It chose the
//! complete link. `tuning.json` was the first holdout. The complete link at
//! the old line of 450 failed on it, with 7 mixed libraries of 50, so it
//! helped to choose the line of 550. `holdout.json` holds other procedures,
//! written before that choice and scored after it. It is the honest check:
//! do not tune the rule on it.
//!
//! The two pass lines are the lines that the assay registered: at most 5
//! mixed libraries of 50, and a mean adjusted Rand index of 0.80 or more.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use littleguy_core::config::SkillConsolidateConfig;
use littleguy_core::skill_overlap::{Record, Sided, Step, clusters};
use serde::Deserialize;

const ASSAY: &str = include_str!("fixtures/skill_clusters/assay.json");
const TUNING: &str = include_str!("fixtures/skill_clusters/tuning.json");
const HOLDOUT: &str = include_str!("fixtures/skill_clusters/holdout.json");

/// The variants that the generator draws for each procedure. A library
/// takes the first [`KEPT`] of them, so the assay corpus gives the
/// libraries of the assay.
const DRAWN: usize = 10;
const KEPT: usize = 3;

type Steps = Vec<Vec<String>>;

#[derive(Deserialize)]
struct Corpus {
    /// Each procedure, with the tools of each step.
    families: BTreeMap<String, Steps>,
    /// The tools that an edit may add.
    catalog: Vec<String>,
}

/// xorshift64*, as in the assay.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    const fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        let n = u64::try_from(n).unwrap_or(u64::MAX);
        usize::try_from(self.next() % n).unwrap_or(0)
    }

    /// Whether a draw falls under `tenths` of 10.
    const fn chance(&mut self, tenths: u128) -> bool {
        ((self.next() >> 11) as u128) * 10 < tenths << 53
    }
}

/// `base` after one or two edits: drop, insert, repeat or swap a step, or
/// add a tool to a step.
fn variant(rng: &mut Rng, base: &Steps, catalog: &[String]) -> Steps {
    let mut steps = base.clone();
    for _ in 0..=rng.below(2) {
        match rng.below(5) {
            0 if steps.len() >= 4 => {
                let at = rng.below(steps.len());
                steps.remove(at);
            }
            0 => {}
            1 => {
                let at = rng.below(steps.len() + 1);
                steps.insert(at, vec![catalog[rng.below(catalog.len())].clone()]);
            }
            2 => {
                let at = rng.below(steps.len());
                steps.insert(at + 1, steps[at].clone());
            }
            3 => {
                let at = rng.below(steps.len() - 1);
                steps.swap(at, at + 1);
            }
            _ => {
                let at = rng.below(steps.len());
                steps[at].push(catalog[rng.below(catalog.len())].clone());
            }
        }
    }
    steps
}

/// The tool calls of the turn that drafted `steps`, with the calls that
/// every drafting turn may make.
fn trace(rng: &mut Rng, steps: &Steps) -> Vec<String> {
    let mut calls = Vec::new();
    for (tool, tenths) in [("list_plans", 5), ("recall", 5), ("load_skill", 3)] {
        if rng.chance(tenths) {
            calls.push(tool.to_owned());
        }
    }
    for tool in steps.iter().flatten() {
        for _ in 0..=rng.below(2) {
            calls.push(tool.clone());
        }
    }
    calls.push("propose_skill".to_owned());
    calls
}

/// One skill of a library: its procedure, its record and its trace.
struct Skill {
    family: usize,
    record: Record,
    trace: Vec<String>,
}

fn library(corpus: &Corpus, seed: u64) -> Vec<Skill> {
    let mut rng = Rng::new(seed);
    let mut skills = Vec::new();
    for (family, base) in corpus.families.values().enumerate() {
        for drawn in 0..DRAWN {
            let steps = variant(&mut rng, base, &corpus.catalog);
            let trace = trace(&mut rng, &steps);
            if drawn < KEPT {
                skills.push(Skill {
                    family,
                    record: Record {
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
                    },
                    trace,
                });
            }
        }
    }
    skills
}

/// The pairs among `n` things.
fn pairs(n: usize) -> f64 {
    u32::try_from(n * n.saturating_sub(1) / 2).map_or(f64::INFINITY, f64::from)
}

/// The adjusted Rand index of `found` against the procedures of `skills`:
/// 1 for the same groups, about 0 for a random grouping.
fn rand_index(skills: &[Skill], found: &[Vec<usize>]) -> f64 {
    let mut families: BTreeMap<usize, usize> = BTreeMap::new();
    let mut cells: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for (at, cluster) in found.iter().enumerate() {
        for &member in cluster {
            *families.entry(skills[member].family).or_default() += 1;
            *cells.entry((skills[member].family, at)).or_default() += 1;
        }
    }
    let both: f64 = cells.into_values().map(pairs).sum();
    let left: f64 = families.into_values().map(pairs).sum();
    let right: f64 = found.iter().map(|cluster| pairs(cluster.len())).sum();
    let chance = left * right / pairs(skills.len());
    (both - chance) / (f64::midpoint(left, right) - chance)
}

/// The mixed libraries and the mean Rand index over 50 `seeds`, at the
/// default config.
fn measure(
    corpus: &str,
    seeds: std::ops::RangeInclusive<u64>,
    traces: bool,
) -> Result<(u32, f64), Box<dyn Error>> {
    let corpus: Corpus = serde_json::from_str(corpus)?;
    let config = SkillConsolidateConfig::default();
    let merge_at = usize::try_from(config.cluster_min)?;
    let (mut mixed, mut index, mut runs) = (0, 0.0, 0.0);
    for seed in seeds {
        let skills = library(&corpus, seed);
        let items: Vec<Sided<'_>> = skills
            .iter()
            .map(|skill| Sided {
                record: &skill.record,
                trace: if traces { &skill.trace } else { &[] },
            })
            .collect();
        let found = clusters(&items, config.cluster_at);
        let mixes_two = found.iter().any(|cluster| {
            let families: BTreeSet<usize> = cluster.iter().map(|&at| skills[at].family).collect();
            cluster.len() >= merge_at && families.len() > 1
        });
        mixed += u32::from(mixes_two);
        index += rand_index(&skills, &found);
        runs += 1.0;
    }
    Ok((mixed, index / runs))
}

fn check(corpus: &str, seeds: std::ops::RangeInclusive<u64>) -> Result<(), Box<dyn Error>> {
    for traces in [true, false] {
        let (mixed, index) = measure(corpus, seeds.clone(), traces)?;
        println!("traces {traces}: {mixed} of 50 mixed, mean Rand index {index:.3}");
        assert!(
            mixed <= 5,
            "traces {traces}: {mixed} of 50 libraries queue a merge of two procedures"
        );
        assert!(
            index >= 0.80,
            "traces {traces}: the mean Rand index is {index:.3}"
        );
    }
    Ok(())
}

#[test]
fn the_default_line_keeps_the_procedures_of_the_assay_apart() -> Result<(), Box<dyn Error>> {
    check(ASSAY, 1..=50)
}

#[test]
fn the_default_line_keeps_the_procedures_of_the_tuning_set_apart() -> Result<(), Box<dyn Error>> {
    check(TUNING, 101..=150)
}

#[test]
fn the_default_line_keeps_the_procedures_of_the_holdout_apart() -> Result<(), Box<dyn Error>> {
    check(HOLDOUT, 201..=250)
}
