//! The distinctness gate of a skill draft (ADR
//! `skills-consolidate-before-accept`).
//!
//! A library of variants of one procedure makes skill selection fail. So a
//! draft is compared with each kept skill and each waiting draft by what
//! it does, with `littleguy_core::skill_overlap`. A draft that does what a
//! kept skill does becomes a revision of that skill. A draft that does
//! what a waiting draft does is refused, so the assistant revises that
//! draft after it reads it.

use autumn_harvest_agent::AgentError;
use littleguy_core::config::SkillConsolidateConfig;
use littleguy_core::skill_overlap::{self, Record, Sided};
use littleguy_stores::SqliteStores;
use littleguy_stores::skill_drafts::KeptRecord;

use crate::protocol::{
    CategoryCount, ClusterLink, ClusterMember, SkillCluster, SkillConsolidation,
};
use crate::skills::Skill;

/// One skill to compare a draft with.
#[derive(Debug, Clone)]
pub struct Rival {
    /// Its name.
    pub name: String,
    /// Whether it is a kept skill, not a waiting draft.
    pub kept: bool,
    /// Its record.
    pub record: Record,
    /// The tool calls of the turn that drafted it.
    pub trace: Vec<String>,
}

/// What the gate says of a draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Distinct {
    /// The draft is a skill of its own.
    New,
    /// The draft does what the kept skill `of` does. It becomes a revision
    /// of it.
    VariantOfKept {
        /// The kept skill.
        of: String,
        /// The overlap, from 0 to 1000.
        score: u32,
    },
    /// The draft does what the waiting draft `of` does. It is refused.
    VariantOfDraft {
        /// The waiting draft.
        of: String,
        /// The overlap, from 0 to 1000.
        score: u32,
    },
}

/// The tools that only reach other tools. A call of one says nothing of
/// what a turn did.
const META_TOOLS: [&str; 4] = [
    "discover_tools",
    "describe_tool",
    "execute_tool",
    "discover_skills",
];

/// `trace` without the meta tools.
#[must_use]
pub fn plain_trace(trace: Vec<String>) -> Vec<String> {
    trace
        .into_iter()
        .filter(|tool| !META_TOOLS.contains(&tool.as_str()))
        .collect()
}

/// Whether the draft `name` with `record` and `trace` is a skill of its
/// own among `rivals`. A draft with the name of a rival revises that rival
/// by name, so it keeps its target and the gate passes it. Otherwise the
/// nearest rival at or above `config.distinct_below` decides, and a tie
/// goes to a kept skill.
#[must_use]
pub fn check(
    name: &str,
    record: &Record,
    trace: &[String],
    rivals: &[Rival],
    config: SkillConsolidateConfig,
) -> Distinct {
    if !config.on || rivals.iter().any(|rival| rival.name == name) {
        return Distinct::New;
    }
    let draft = Sided { record, trace };
    let nearest = rivals
        .iter()
        .map(|rival| {
            let score = skill_overlap::overlap(
                draft,
                Sided {
                    record: &rival.record,
                    trace: &rival.trace,
                },
            );
            (score, rival)
        })
        .filter(|(score, _)| *score >= config.distinct_below)
        .max_by(|(a, left), (b, right)| {
            a.cmp(b)
                .then(left.kept.cmp(&right.kept))
                .then(right.name.cmp(&left.name))
        });
    match nearest {
        None => Distinct::New,
        Some((score, rival)) if rival.kept => Distinct::VariantOfKept {
            of: rival.name.clone(),
            score,
        },
        Some((score, rival)) => Distinct::VariantOfDraft {
            of: rival.name.clone(),
            score,
        },
    }
}

/// Whether `skill` has the text of `description` and `body`. littleguy
/// writes the script sections again by itself, so both bodies are compared
/// with every section written the same way.
#[must_use]
pub fn same_text(description: &str, body: &str, skill: &Skill) -> bool {
    description.trim() == skill.description.trim()
        && unfilled(body).trim() == unfilled(&skill.body).trim()
}

/// `body` with each script section written as for a missing script.
#[cfg(feature = "scripts")]
fn unfilled(body: &str) -> String {
    crate::script_docs::fill(body, &|_| None)
}

/// A build with no scripts writes no sections.
#[cfg(not(feature = "scripts"))]
fn unfilled(body: &str) -> String {
    body.to_owned()
}

/// Whether the record `kept` describes the text that `skill` has now. A
/// record that names no text describes none, since nothing says which text
/// it is of.
#[must_use]
pub fn describes(kept: &KeptRecord, skill: &Skill) -> bool {
    kept.name == skill.name
        && kept
            .text
            .as_ref()
            .is_some_and(|(description, body)| same_text(description, body, skill))
}

/// The records of `skills`: each kept record whose text the skill still
/// has. The skills folder is the one source (ADR 0024), so an edit there
/// ends a record as an owner add does (issue 566).
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn records(stores: &SqliteStores, skills: &[Skill]) -> Result<Vec<KeptRecord>, AgentError> {
    let mut records = stores.skill_records()?;
    records.retain(|kept| skills.iter().any(|skill| describes(kept, skill)));
    Ok(records)
}

/// The kept skills `skills` and the waiting drafts, each with its record.
/// A skill or a draft with no record that parses is left out, and so is a
/// skill whose text changed since its record.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn rivals(stores: &SqliteStores, skills: &[Skill]) -> Result<Vec<Rival>, AgentError> {
    let parse = |record: &str, trace: &str| {
        let record = serde_json::from_str(record).ok()?;
        let trace = serde_json::from_str(trace).unwrap_or_default();
        Some((record, trace))
    };
    let kept = records(stores, skills)?.into_iter().filter_map(|kept| {
        let (record, trace) = parse(&kept.record, &kept.trace)?;
        Some(Rival {
            name: kept.name,
            kept: true,
            record,
            trace,
        })
    });
    let waiting = stores.skill_drafts()?.into_iter().filter_map(|draft| {
        let (record, trace) = parse(&draft.record, &draft.trace)?;
        Some(Rival {
            name: draft.name,
            kept: false,
            record,
            trace,
        })
    });
    Ok(kept.chain(waiting).collect())
}

/// The clusters of `rivals` at `config.cluster_at`, the largest first, and
/// the categories of `kept` over `config.per_category`.
///
/// `kept` names each kept skill with its category. A kept skill that no
/// rival records is listed as unrecorded: no cluster can count it yet.
#[must_use]
pub fn consolidation(
    rivals: &[Rival],
    kept: &[(String, Option<String>)],
    config: SkillConsolidateConfig,
) -> SkillConsolidation {
    let items: Vec<Sided<'_>> = rivals
        .iter()
        .map(|rival| Sided {
            record: &rival.record,
            trace: &rival.trace,
        })
        .collect();
    let is_kept: Vec<bool> = rivals.iter().map(|rival| rival.kept).collect();
    let mut clusters: Vec<SkillCluster> =
        skill_overlap::clusters_kept_first(&items, &is_kept, config.cluster_at)
            .into_iter()
            .filter(|members| members.len() > 1)
            .map(|members| cluster_of(rivals, &items, &members, config))
            .collect();
    clusters.sort_by(|a, b| {
        b.members
            .len()
            .cmp(&a.members.len())
            .then_with(|| a.members[0].name.cmp(&b.members[0].name))
    });
    let mut counts: std::collections::BTreeMap<&str, u32> = std::collections::BTreeMap::new();
    for category in kept.iter().filter_map(|(_, category)| category.as_deref()) {
        *counts.entry(category).or_default() += 1;
    }
    let over_cap = counts
        .into_iter()
        .filter(|(_, count)| *count > config.per_category)
        .map(|(category, count)| CategoryCount {
            category: category.to_owned(),
            kept: count,
        })
        .collect();
    let unrecorded = kept
        .iter()
        .filter(|(name, _)| !rivals.iter().any(|rival| rival.kept && &rival.name == name))
        .map(|(name, _)| name.clone())
        .collect();
    SkillConsolidation {
        on: config.on,
        cluster_at: config.cluster_at,
        cluster_min: config.cluster_min,
        per_category: config.per_category,
        clusters,
        over_cap,
        unrecorded,
        merges: Vec::new(),
        asks: Vec::new(),
    }
}

/// The cluster of the `members` indices of `rivals`, with each link.
fn cluster_of(
    rivals: &[Rival],
    items: &[Sided<'_>],
    members: &[usize],
    config: SkillConsolidateConfig,
) -> SkillCluster {
    let mut ordered = members.to_vec();
    ordered.sort_by(|a, b| rivals[*a].name.cmp(&rivals[*b].name));
    let mut links = Vec::new();
    for (at, a) in ordered.iter().enumerate() {
        for b in &ordered[at + 1..] {
            let score = skill_overlap::overlap(items[*a], items[*b]);
            if score >= config.cluster_at {
                links.push(ClusterLink {
                    a: rivals[*a].name.clone(),
                    b: rivals[*b].name.clone(),
                    score,
                });
            }
        }
    }
    SkillCluster {
        mergeable: u32::try_from(ordered.len()).unwrap_or(u32::MAX) >= config.cluster_min,
        members: ordered
            .iter()
            .map(|at| ClusterMember {
                name: rivals[*at].name.clone(),
                kept: rivals[*at].kept,
            })
            .collect(),
        links,
        merge: crate::protocol::MergeState::Short,
        digest: String::new(),
    }
}

/// The sections of a markdown `body`: each heading line starts one, and
/// the text before the first heading is the section with no heading. A
/// section is named by its heading path, such as `Deploy / Check`, so a
/// heading that repeats under two parents names two sections.
pub fn sections(body: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = vec![(String::new(), String::new())];
    let mut parents: Vec<(usize, String)> = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            let heading = trimmed.trim_start_matches('#').trim().to_owned();
            parents.retain(|(parent, _)| *parent < level);
            parents.push((level, heading));
            let path: Vec<&str> = parents.iter().map(|(_, name)| name.as_str()).collect();
            found.push((path.join(" / "), String::new()));
        } else if let Some((_, text)) = found.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    found
        .into_iter()
        .map(|(heading, text)| (heading, text.trim().to_owned()))
        .filter(|(heading, text)| !heading.is_empty() || !text.is_empty())
        .collect()
}

/// How the sections of `new` differ from those of `old`, matched by
/// heading path and, for a path that repeats, by its occurrence. The
/// sections of `new` come first, in its order, then each section of `old`
/// that no section of `new` matched.
#[must_use]
pub fn section_diff(old: &str, new: &str) -> Vec<crate::protocol::SectionChange> {
    let (old, new) = (sections(old), sections(new));
    let change = |heading: &str, kind: &str, old: &str, new: &str| crate::protocol::SectionChange {
        heading: heading.to_owned(),
        change: kind.to_owned(),
        old: old.to_owned(),
        new: new.to_owned(),
    };
    let mut matched = vec![false; old.len()];
    let mut changes = Vec::with_capacity(new.len());
    for (heading, text) in &new {
        let found = old
            .iter()
            .enumerate()
            .position(|(at, (name, _))| name == heading && !matched[at]);
        changes.push(found.map_or_else(
            || change(heading, "added", "", text),
            |at| {
                matched[at] = true;
                let before = &old[at].1;
                let kind = if before == text { "same" } else { "changed" };
                change(heading, kind, before, text)
            },
        ));
    }
    changes.extend(
        old.iter()
            .zip(matched)
            .filter(|(_, taken)| !taken)
            .map(|((heading, text), _)| change(heading, "removed", text, "")),
    );
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use littleguy_core::skill_overlap::Step;

    /// Issue 566: an edit of the owner changes the text. A script section
    /// that littleguy writes again does not.
    #[cfg(feature = "scripts")]
    #[test]
    fn a_new_script_section_is_the_same_text_and_an_edit_is_not() {
        let skill = |description: &str, body: &str| Skill {
            name: String::from("walk"),
            description: description.to_owned(),
            body: body.to_owned(),
            author: None,
            category: None,
            path: std::path::PathBuf::new(),
        };
        let section =
            |inner: &str| format!("1. Walk.\n<!-- lg:script w -->\n{inner}\n<!-- /lg:script w -->");
        let old = section("Usage: `w a`");
        let same = |now: &Skill| same_text("Walk it.", &old, now);
        assert!(same(&skill("Walk it.", &old)));
        assert!(same(&skill(
            "Walk it.",
            &format!("{}\n", section("Usage: `w b`"))
        )));
        assert!(!same(&skill(
            "Walk it.",
            &old.replace("1. Walk.", "1. Run.")
        )));
        assert!(!same(&skill("Run it.", &old)));
    }

    fn record(tools: &[&str]) -> Record {
        Record {
            trigger: "a red run".to_owned(),
            steps: tools
                .iter()
                .map(|tool| Step {
                    verb: "do".to_owned(),
                    tools: vec![(*tool).to_owned()],
                })
                .collect(),
            check: "green".to_owned(),
            boundary: "not a fork".to_owned(),
        }
    }

    fn rival(name: &str, kept: bool, tools: &[&str]) -> Rival {
        Rival {
            name: name.to_owned(),
            kept,
            record: record(tools),
            trace: Vec::new(),
        }
    }

    const ON: SkillConsolidateConfig = SkillConsolidateConfig {
        on: true,
        distinct_below: 600,
        cluster_at: 550,
        cluster_min: 3,
        per_category: 5,
    };

    #[test]
    fn a_draft_like_a_kept_skill_is_its_variant() {
        let rivals = [rival("fix-ci", true, &["fetch", "grep", "write"])];
        let draft = record(&["fetch", "grep", "write"]);
        assert_eq!(
            check("repair-ci", &draft, &[], &rivals, ON),
            Distinct::VariantOfKept {
                of: "fix-ci".to_owned(),
                score: 1000
            }
        );
    }

    #[test]
    fn a_draft_like_a_waiting_draft_is_refused() {
        let rivals = [rival("fix-ci", false, &["fetch", "grep"])];
        assert!(matches!(
            check("repair-ci", &record(&["fetch", "grep"]), &[], &rivals, ON),
            Distinct::VariantOfDraft { .. }
        ));
    }

    #[test]
    fn a_tie_goes_to_the_kept_skill() {
        let rivals = [
            rival("a-draft", false, &["fetch", "grep"]),
            rival("b-kept", true, &["fetch", "grep"]),
        ];
        assert!(matches!(
            check("new", &record(&["fetch", "grep"]), &[], &rivals, ON),
            Distinct::VariantOfKept { of, .. } if of == "b-kept"
        ));
    }

    #[test]
    fn its_own_name_and_a_low_overlap_never_count() {
        let rivals = [
            rival("fix-ci", true, &["fetch", "grep"]),
            rival("mail", true, &["send_mail"]),
        ];
        let draft = record(&["fetch", "grep"]);
        assert_eq!(check("fix-ci", &draft, &[], &rivals, ON), Distinct::New);
        assert_eq!(
            check("x", &record(&["wake"]), &[], &rivals, ON),
            Distinct::New
        );
    }

    // Regression: two kept skills that overlap (one kept apart by the
    // owner). A revision of either by its name keeps its own target.
    #[test]
    fn a_revision_by_name_keeps_its_target_beside_a_twin() {
        let rivals = [
            rival("fix-ci", true, &["fetch", "grep"]),
            rival("repair-ci", true, &["fetch", "grep"]),
        ];
        let draft = record(&["fetch", "grep"]);
        assert_eq!(check("repair-ci", &draft, &[], &rivals, ON), Distinct::New);
        assert_eq!(check("fix-ci", &draft, &[], &rivals, ON), Distinct::New);
    }

    #[test]
    fn consolidation_lists_clusters_caps_and_unrecorded_skills() {
        let rivals = [
            rival("a-fix", true, &["fetch", "grep", "write"]),
            rival("b-fix", true, &["fetch", "grep", "write", "test"]),
            rival("c-fix", false, &["fetch", "grep", "test"]),
            rival("mail", true, &["send_mail"]),
        ];
        let kept = [
            ("a-fix".to_owned(), Some("ci".to_owned())),
            ("b-fix".to_owned(), Some("ci".to_owned())),
            ("mail".to_owned(), Some("ci".to_owned())),
            ("old".to_owned(), None),
        ];
        let config = SkillConsolidateConfig {
            per_category: 2,
            ..ON
        };
        let found = consolidation(&rivals, &kept, config);
        assert_eq!(found.clusters.len(), 1, "mail stands alone");
        let cluster = &found.clusters[0];
        let names: Vec<&str> = cluster.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["a-fix", "b-fix", "c-fix"]);
        assert!(cluster.mergeable);
        assert!(!cluster.members[2].kept);
        assert!(cluster.links.iter().all(|link| link.score >= 550));
        assert_eq!(
            found.over_cap,
            [CategoryCount {
                category: "ci".to_owned(),
                kept: 3
            }]
        );
        assert_eq!(found.unrecorded, ["old"]);
        let strict = consolidation(
            &rivals,
            &kept,
            SkillConsolidateConfig {
                cluster_min: 4,
                ..config
            },
        );
        assert!(!strict.clusters[0].mergeable);
    }

    // The draft is nearer to `b-fix` than `a-fix` is, as the draft of a
    // merge can be. The kept pair stays together.
    #[test]
    fn a_draft_never_takes_a_kept_skill_from_its_cluster() {
        let rivals = [
            rival("a-fix", true, &["fetch", "grep", "write"]),
            rival("b-fix", true, &["fetch", "grep", "write", "test"]),
            rival(
                "z-draft",
                false,
                &["fetch", "grep", "write", "test", "push"],
            ),
        ];
        let config = SkillConsolidateConfig {
            cluster_at: 700,
            ..ON
        };
        let found = consolidation(&rivals, &[], config);
        let names: Vec<&str> = found.clusters[0]
            .members
            .iter()
            .map(|member| member.name.as_str())
            .collect();
        assert_eq!(names, ["a-fix", "b-fix"]);
    }

    #[test]
    fn off_lets_every_draft_through() {
        let rivals = [rival("fix-ci", true, &["fetch"])];
        let off = SkillConsolidateConfig { on: false, ..ON };
        assert_eq!(
            check("y", &record(&["fetch"]), &[], &rivals, off),
            Distinct::New
        );
    }

    // Regression: a heading that repeats under two parents, or twice under
    // one, names its own sections, and a deleted one shows as removed.
    #[test]
    fn a_repeated_heading_keeps_each_section_and_its_removal() {
        let old = "# Deploy\n## Check\nGreen.\n# Roll back\n## Check\nOld.\n## Check\nGone.";
        let new = "# Deploy\n## Check\nGreen.\n# Roll back\n## Check\nOld.";
        let diff = section_diff(old, new);
        let row = |heading: &str, kind: &str| {
            diff.iter()
                .filter(|change| change.heading == heading && change.change == kind)
                .count()
        };
        assert_eq!(row("Deploy / Check", "same"), 1);
        assert_eq!(row("Roll back / Check", "same"), 1);
        assert_eq!(row("Roll back / Check", "removed"), 1);
        assert_eq!(diff.iter().filter(|c| c.change == "removed").count(), 1);
    }

    #[test]
    fn a_section_diff_matches_by_heading() {
        let old = "Intro.\n## Steps\n1. Fetch.\n## Check\nGreen.\n## Old\nGone.";
        let new = "Intro.\n## Steps\n1. Fetch.\n2. Grep.\n## Check\nGreen.\n## Boundary\nNo forks.";
        let diff = section_diff(old, new);
        let kinds: Vec<(&str, &str)> = diff
            .iter()
            .map(|change| (change.heading.as_str(), change.change.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("", "same"),
                ("Steps", "changed"),
                ("Check", "same"),
                ("Boundary", "added"),
                ("Old", "removed"),
            ]
        );
        assert_eq!(diff[1].old, "1. Fetch.");
        assert_eq!(diff[1].new, "1. Fetch.\n2. Grep.");
    }

    #[test]
    fn the_meta_tools_leave_the_trace() {
        let trace = vec![
            "discover_tools".to_owned(),
            "fetch".to_owned(),
            "execute_tool".to_owned(),
        ];
        assert_eq!(plain_trace(trace), ["fetch"]);
    }
}
