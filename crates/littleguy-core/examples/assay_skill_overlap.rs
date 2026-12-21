//! NON-PRODUCTION. NEVER MERGE. Prospect assay apparatus.
//!
//! It scores synthetic skill variants with the shipped `skill_overlap`
//! and reports the measures of `assay/skill-overlap-lines/PREREGISTRATION.md`.
#![allow(clippy::all, clippy::pedantic, clippy::nursery)]

use std::collections::{BTreeMap, BTreeSet};

use littleguy_core::skill_overlap::{Record, Sided, Step, clusters, overlap};
use serde_json::Value;

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn chance(&mut self, p: f64) -> bool {
        ((self.next() >> 11) as f64 / (1u64 << 53) as f64) < p
    }
}

type Steps = Vec<Vec<String>>;

fn variant(rng: &mut Rng, base: &Steps, catalog: &[String]) -> Steps {
    let mut s = base.clone();
    let k = 1 + rng.below(2);
    for _ in 0..k {
        match rng.below(5) {
            0 => {
                if s.len() >= 4 {
                    let at = rng.below(s.len());
                    s.remove(at);
                }
            }
            1 => {
                let at = rng.below(s.len() + 1);
                let tool = catalog[rng.below(catalog.len())].clone();
                s.insert(at, vec![tool]);
            }
            2 => {
                let at = rng.below(s.len());
                let copy = s[at].clone();
                s.insert(at + 1, copy);
            }
            3 => {
                if s.len() >= 2 {
                    let at = rng.below(s.len() - 1);
                    s.swap(at, at + 1);
                }
            }
            _ => {
                let at = rng.below(s.len());
                if s[at].len() < 8 {
                    let tool = catalog[rng.below(catalog.len())].clone();
                    s[at].push(tool);
                }
            }
        }
    }
    s
}

fn trace(rng: &mut Rng, steps: &Steps) -> Vec<String> {
    let mut t = Vec::new();
    if rng.chance(0.5) {
        t.push("list_plans".to_owned());
    }
    if rng.chance(0.5) {
        t.push("recall".to_owned());
    }
    if rng.chance(0.3) {
        t.push("load_skill".to_owned());
    }
    for step in steps {
        for tool in step {
            for _ in 0..1 + rng.below(2) {
                t.push(tool.clone());
            }
        }
    }
    t.push("propose_skill".to_owned());
    t
}

fn record(steps: &Steps) -> Record {
    Record {
        trigger: "t".to_owned(),
        steps: steps
            .iter()
            .map(|tools| Step { verb: "v".to_owned(), tools: tools.clone() })
            .collect(),
        check: "c".to_owned(),
        boundary: "b".to_owned(),
    }
}

fn jaccard_only(a: &Record, b: &Record) -> u32 {
    let set = |r: &Record| -> BTreeSet<String> {
        r.steps.iter().flat_map(|s| s.tools.iter().cloned()).collect()
    };
    let (a, b) = (set(a), set(b));
    let union = a.union(&b).count();
    if union == 0 {
        return 0;
    }
    (a.intersection(&b).count() * 1000 / union) as u32
}

fn choose2(n: u64) -> f64 {
    (n * n.saturating_sub(1) / 2) as f64
}

fn ari(labels: &[usize], found: &[Vec<usize>]) -> f64 {
    let n = labels.len() as u64;
    let mut table: BTreeMap<(usize, usize), u64> = BTreeMap::new();
    let mut a: BTreeMap<usize, u64> = BTreeMap::new();
    let mut b: BTreeMap<usize, u64> = BTreeMap::new();
    for (c, members) in found.iter().enumerate() {
        for &m in members {
            *table.entry((labels[m], c)).or_default() += 1;
            *a.entry(labels[m]).or_default() += 1;
            *b.entry(c).or_default() += 1;
        }
    }
    let index: f64 = table.values().map(|&x| choose2(x)).sum();
    let sa: f64 = a.values().map(|&x| choose2(x)).sum();
    let sb: f64 = b.values().map(|&x| choose2(x)).sum();
    let expected = sa * sb / choose2(n);
    let max = (sa + sb) / 2.0;
    if (max - expected).abs() < f64::EPSILON {
        return 1.0;
    }
    (index - expected) / (max - expected)
}

#[derive(Default)]
struct Tally {
    variant: u64,
    variant_hit: u64,
    distinct: u64,
    distinct_hit: u64,
    sibling: u64,
    sibling_hit: u64,
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "assay/skill-overlap-lines/families.json".to_owned());
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let catalog: Vec<String> = serde_json::from_value(corpus["catalog"].clone()).unwrap();
    let families: BTreeMap<String, Steps> =
        serde_json::from_value(corpus["families"].clone()).unwrap();
    let siblings: Vec<Vec<String>> = serde_json::from_value(corpus["siblings"].clone()).unwrap();
    let names: Vec<&String> = families.keys().collect();
    let group_of = |f: usize| -> Option<usize> {
        siblings.iter().position(|g| g.contains(names[f]))
    };
    let lines: Vec<u32> = (300..=900).step_by(50).collect();
    // arm -> score kind -> line -> tally
    let arms = ["traces", "no-traces"];
    let kinds = ["shipped", "control-jaccard"];
    let mut tallies: BTreeMap<(usize, usize, u32), Tally> = BTreeMap::new();
    let mut mixed: BTreeMap<(usize, usize, u32), u64> = BTreeMap::new();
    let mut aris: BTreeMap<(usize, usize, u32), f64> = BTreeMap::new();
    let mut worst_distinct: Vec<(u32, String, String)> = Vec::new();
    let seeds = 1..=50u64;
    for seed in seeds.clone() {
        let mut rng = Rng::new(seed);
        let mut items: Vec<(usize, Record, Vec<String>)> = Vec::new();
        for (f, name) in names.iter().enumerate() {
            for _ in 0..10 {
                let steps = variant(&mut rng, &families[*name], &catalog);
                let t = trace(&mut rng, &steps);
                items.push((f, record(&steps), t));
            }
        }
        for (arm, _) in arms.iter().enumerate() {
            let empty: Vec<String> = Vec::new();
            let sided = |i: usize| Sided {
                record: &items[i].1,
                trace: if arm == 0 { &items[i].2 } else { &empty },
            };
            for (kind, _) in kinds.iter().enumerate() {
                let score = |i: usize, j: usize| {
                    if kind == 0 {
                        overlap(sided(i), sided(j))
                    } else {
                        jaccard_only(&items[i].1, &items[j].1)
                    }
                };
                for i in 0..items.len() {
                    for j in i + 1..items.len() {
                        let s = score(i, j);
                        let (fi, fj) = (items[i].0, items[j].0);
                        if arm == 0 && kind == 0 && fi != fj && s >= 600 {
                            worst_distinct.push((s, names[fi].clone(), names[fj].clone()));
                        }
                        for &line in &lines {
                            let t = tallies.entry((arm, kind, line)).or_default();
                            let hit = u64::from(s >= line);
                            if fi == fj {
                                t.variant += 1;
                                t.variant_hit += hit;
                            } else {
                                t.distinct += 1;
                                t.distinct_hit += hit;
                                if group_of(fi).is_some() && group_of(fi) == group_of(fj) {
                                    t.sibling += 1;
                                    t.sibling_hit += hit;
                                }
                            }
                        }
                    }
                }
                // Libraries: the first 3 variants of each family.
                let library: Vec<usize> = (0..names.len())
                    .flat_map(|f| (0..3).map(move |v| f * 10 + v))
                    .collect();
                let labels: Vec<usize> = library.iter().map(|&i| items[i].0).collect();
                for &line in &lines {
                    let found = if kind == 0 {
                        let sides: Vec<Sided<'_>> = library.iter().map(|&i| sided(i)).collect();
                        clusters(&sides, line)
                    } else {
                        // Single link on the control score.
                        let n = library.len();
                        let mut root: Vec<usize> = (0..n).collect();
                        fn find(r: &mut [usize], mut x: usize) -> usize {
                            while r[x] != x {
                                x = r[x];
                            }
                            x
                        }
                        for a in 0..n {
                            for b in a + 1..n {
                                if score(library[a], library[b]) >= line {
                                    let (ra, rb) = (find(&mut root, a), find(&mut root, b));
                                    root[ra.max(rb)] = ra.min(rb);
                                }
                            }
                        }
                        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
                        for a in 0..n {
                            let r = find(&mut root, a);
                            groups.entry(r).or_default().push(a);
                        }
                        groups.into_values().collect()
                    };
                    let is_mixed = found.iter().any(|c| {
                        c.len() >= 3 && c.iter().map(|&m| labels[m]).collect::<BTreeSet<_>>().len() >= 2
                    });
                    *mixed.entry((arm, kind, line)).or_default() += u64::from(is_mixed);
                    *aris.entry((arm, kind, line)).or_default() += ari(&labels, &found);
                    if arm == 0 && kind == 0 && line == 450 && seed <= 3 {
                        let sizes: Vec<usize> = found.iter().map(Vec::len).collect();
                        println!("seed {seed} library clusters at 450 (sizes): {sizes:?}");
                        for c in found.iter().filter(|c| c.len() >= 3) {
                            let fams: BTreeSet<&String> = c.iter().map(|&m| names[labels[m]]).collect();
                            if fams.len() >= 2 {
                                println!("  mixed: {fams:?}");
                            }
                        }
                    }
                }
            }
        }
    }
    let n_seeds = 50.0;
    for (arm, arm_name) in arms.iter().enumerate() {
        for (kind, kind_name) in kinds.iter().enumerate() {
            println!("\n== arm {arm_name}, score {kind_name}");
            println!("line  recall  false-variant  sibling-false  mixed-libs  mean-ARI");
            for &line in &lines {
                let t = &tallies[&(arm, kind, line)];
                println!(
                    "{line:4}  {:.3}   {:.4}         {:.4}         {:2}/50      {:.3}",
                    t.variant_hit as f64 / t.variant as f64,
                    t.distinct_hit as f64 / t.distinct as f64,
                    t.sibling_hit as f64 / t.sibling as f64,
                    mixed[&(arm, kind, line)],
                    aris[&(arm, kind, line)] / n_seeds,
                );
            }
        }
    }
    let mut by_pair: BTreeMap<(String, String), u64> = BTreeMap::new();
    for (_, a, b) in &worst_distinct {
        let key = if a < b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) };
        *by_pair.entry(key).or_default() += 1;
    }
    let mut ranked: Vec<_> = by_pair.into_iter().collect();
    ranked.sort_by(|x, y| y.1.cmp(&x.1));
    println!("\nDistinct pairs >= 600 (primary arm), by family pair, top 10:");
    for ((a, b), n) in ranked.iter().take(10) {
        println!("  {n:5}  {a} / {b}");
    }
}
