//! `audit`: the ends, replaces and disputes of the store that join two
//! entries that share little meaning, through Polygraph.
//!
//! The store writes three edges between two entries:
//!
//! - `ENDS` goes from a new fact to an older entry that it made false
//!   (ADR `a-fact-ends-what-it-makes-false`). The ended entry leaves the
//!   memory.
//! - `REPLACES` goes from a new version of a fact to the version that it
//!   replaced.
//! - `CONTRADICTS` joins two findings that cannot both be true.
//!
//! Each edge says that its two ends speak of one thing. Polygraph checks
//! that the vectors agree: it flags an edge whose ends are less alike than
//! the rule of its label asks. A flagged `ENDS` can mean that a true fact
//! left the memory by mistake.
//!
//! Polygraph reads every node of the database and takes no node list. It
//! has no `k`, so no node crowds its answer, and the database holds one
//! owner. So it runs on the store itself, with no copy, and the view keeps
//! only the edges of the scopes of the caller (ADR `explore-through-a-copy`).
//!
//! The view changes nothing. A flag that a `memory` edit can fix carries
//! that edit in `suggest`. The assistant sends it with the `memory` tool,
//! so the engine rules and the held writes apply to it as to any edit.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::{MemoryOp, MemoryStore};
use autumn_plugin_aletheiadb::aletheiadb::core::graph::Node;
use autumn_plugin_aletheiadb::aletheiadb::experimental::diagnostics::polygraph::{
    Polygraph, PolygraphRule,
};
use autumn_plugin_aletheiadb::aletheiadb::{self, NodeId, PropertyValue};
use autumn_plugin_aletheiadb::{AletheiaDbError, ErrorKind as DbErrorKind};
use littleguy_core::conflict::without_date;
use littleguy_core::explore::{audit_flag, bound, permille};
use littleguy_core::fact_key::same_fact;
use littleguy_core::held::{guarded, with_tag};
use littleguy_core::recall_window::Window;

use super::super::graph::{CONTRADICTS, EMBEDDING, ENDS, FACT, FINDING, REPLACES};
use super::super::recall::keep;
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, finite};

/// The lowest threshold that a call may set, in thousandths.
pub const MIN_THRESHOLD: u64 = 200;

/// The highest threshold that a call may set, in thousandths.
pub const MAX_THRESHOLD: u64 = 900;

/// The threshold of an `ENDS` when the call names none, in thousandths.
///
/// The conflict check ranks a candidate only at 0.55 or more by default,
/// with a query of the new fact with no date. Two stored facts both carry
/// a date, so the view leaves a margin below the floor.
pub const ENDS_THRESHOLD: u64 = 500;

/// The threshold of a `REPLACES` when the call names none, in thousandths.
///
/// A new version of a fact can change its object a lot, so the rule asks
/// for less.
pub const REPLACES_THRESHOLD: u64 = 400;

/// The threshold of a `CONTRADICTS` when the call names none, in
/// thousandths.
///
/// Two findings of one sweep share its instruction, which
/// lifts their likeness.
pub const CONTRADICTS_THRESHOLD: u64 = 500;

/// The most `REPLACES` that the view follows from an ended fact that ended
/// another, to the current fact that took its place.
pub const MAX_HOPS: usize = 8;

/// The edit key of a fact that the consolidation pass wrote.
const PASS_KEY: &str = "consolidate:";

/// An edge that `audit` checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Checked {
    /// A fact made an older entry false.
    Ends,
    /// A new version of a fact replaced an older one.
    Replaces,
    /// Two findings cannot both be true.
    Contradicts,
}

impl Checked {
    /// Each edge that `audit` checks.
    pub const ALL: [Self; 3] = [Self::Ends, Self::Replaces, Self::Contradicts];

    /// The label of the edge in the store.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ends => ENDS,
            Self::Replaces => REPLACES,
            Self::Contradicts => CONTRADICTS,
        }
    }

    /// The threshold of the edge when the call names none, in thousandths.
    #[must_use]
    pub const fn default_threshold(self) -> u64 {
        match self {
            Self::Ends => ENDS_THRESHOLD,
            Self::Replaces => REPLACES_THRESHOLD,
            Self::Contradicts => CONTRADICTS_THRESHOLD,
        }
    }

    /// The label of the node at each end, and the kind of it.
    const fn node(self) -> (&'static str, RecallKind) {
        match self {
            Self::Ends | Self::Replaces => (FACT, RecallKind::Fact),
            Self::Contradicts => (FINDING, RecallKind::Finding),
        }
    }
}

/// Who wrote a `REPLACES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The consolidation pass, which rewrites the fact of one key.
    Pass,
    /// An edit of the `memory` tool or of a run.
    Edit,
}

/// One `audit` query.
#[derive(Debug, Clone)]
pub struct Audit {
    /// The scopes of facts and of findings. Its query, limit, kinds and
    /// time are not read.
    pub scopes: Recall,
    /// One threshold for every edge, from 0 to 1, or `None` for the
    /// threshold of each label.
    pub threshold: Option<f32>,
    /// The most flags.
    pub limit: usize,
}

/// One edge whose two ends share less meaning than its rule asks.
#[derive(Debug, Clone, PartialEq)]
pub struct Flag {
    /// The edge.
    pub edge: Checked,
    /// The node that the edge starts at: the fact that ended or replaced,
    /// or a finding. Its score is the likeness of the two ends.
    pub from: Recalled,
    /// The node that the edge points to: the ended or replaced entry, or a
    /// finding.
    pub to: Recalled,
    /// For an `ENDS` whose fact has itself been replaced since: the current
    /// fact that took its place.
    pub by: Option<Recalled>,
    /// The cosine similarity of the two ends, from -1 to 1.
    pub similarity: f32,
    /// The threshold of the rule, from 0 to 1.
    pub threshold: f32,
    /// Who wrote a `REPLACES`. `None` for the other edges.
    pub origin: Option<Origin>,
    /// The `memory` edit that undoes the edge, or `None` when no edit can.
    pub suggest: Option<MemoryOp>,
    /// Why the view suggests the edit, or why it suggests none.
    pub why: &'static str,
}

/// The flags of an audit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Audited {
    /// The flags, the newest edge first.
    pub flags: Vec<Flag>,
    /// The flags past the limit.
    pub more: usize,
    /// The edges that the view checked.
    pub checked: usize,
    /// The edges with an end that has no vector to check: it waits for its
    /// embedding, or its vector is empty or not a number.
    pub unchecked: usize,
}

/// An edge that Polygraph flagged, as the engine read it.
#[derive(Debug, Clone, Copy)]
struct Raw {
    edge: Checked,
    source: u64,
    target: u64,
    head: Option<u64>,
    similarity: f32,
    threshold: u16,
    origin: Option<Origin>,
}

/// What the engine read: the flags, the edges checked and the edges that
/// could not be checked.
type Read = (Vec<Raw>, usize, usize);

/// The block and the normal text of an entry.
type Entry = (Option<String>, String);

const WHY_RESTORE: &str = "the two share little meaning, so the end may be a mistake; this \
                           adds the entry again beside the newer one";
const WHY_KEEP_BOTH: &str = "the new version says something else; this keeps the old one too";
const WHY_SAME_KEY: &str = "a current fact has the same subject and relation, so an add would \
                            replace it; only one of the two can stay";
const WHY_PASS: &str = "the consolidation pass rewrote one fact, and only one version of it \
                        can stay";
const WHY_FINDINGS: &str = "two findings that seem to be about different things are marked as \
                            a dispute; no memory edit changes a finding";
const WHY_UNGUARDED: &str = "the entry is in a block that held writes do not guard, so the \
                             view suggests no edit to it";

/// A vector of `size` numbers that are finite and not all zero. Polygraph
/// fails the whole read on a vector of another size, and scores a zero
/// vector as 0, which would flag the edge for no reason.
fn checkable(node: &Node, size: usize) -> bool {
    node.get_property(EMBEDDING)
        .and_then(PropertyValue::as_vector)
        .is_some_and(|vector| {
            vector.len() == size
                && finite(vector)
                && vector.iter().any(|x| x.abs() > f32::MIN_POSITIVE)
        })
}

/// Whether `node` has an end time.
fn ended(node: &Node) -> bool {
    node.get_property("ended_ms")
        .is_some_and(|value| !matches!(value, PropertyValue::Null))
}

/// The string property `key` of `node`.
fn text<'a>(node: &'a Node, key: &str) -> Option<&'a str> {
    node.get_property(key).and_then(PropertyValue::as_str)
}

/// The block and the normal text of the entry of `node`.
fn entry(node: &Node) -> Entry {
    (
        text(node, "block").map(str::to_owned),
        normal(text(node, "text").unwrap_or_default()),
    )
}

/// The text of an entry with no date and with the outside tag, so a
/// restored entry matches the entry that ended: the restore dates it again,
/// and can tag it.
fn normal(entry: &str) -> String {
    with_tag(&without_date(entry))
}

/// The threshold of `edge` for `audit`, in thousandths.
fn threshold_of(edge: Checked, audit: &Audit) -> u16 {
    let asked = audit.threshold.map_or_else(
        || edge.default_threshold(),
        |value| u64::from(permille(value)),
    );
    u16::try_from(bound(asked, MIN_THRESHOLD, MAX_THRESHOLD)).unwrap_or(u16::MAX)
}

/// The current fact that took the place of the ended fact `node`, along
/// its `REPLACES` edges, at most [`MAX_HOPS`] away.
fn head(engine: &aletheiadb::AletheiaDB, node: NodeId) -> Option<u64> {
    let mut at = node;
    for _ in 0..MAX_HOPS {
        let newer = engine
            .get_incoming_edges_with_label(at, REPLACES)
            .into_iter()
            .find_map(|edge| engine.get_edge(edge).ok().map(|edge| edge.source))?;
        if !engine.with_node(newer, ended).ok()? {
            return Some(newer.as_u64());
        }
        at = newer;
    }
    None
}

/// The edges of `audit` that Polygraph flags, the count of the edges that
/// it checked and of those it could not check. Each edge starts at a node
/// of the scope of its kind, and ends at a node of the same label and
/// scope. A `REPLACES` counts only when its new version is current: an
/// older step of a chain says nothing of the memory now.
fn read(
    engine: &aletheiadb::AletheiaDB,
    scopes: &[(Checked, String, u16)],
    size: usize,
) -> Result<Read, aletheiadb::Error> {
    let mut audited: HashMap<u64, (Checked, NodeId, NodeId)> = HashMap::new();
    // The newest node of each entry of the facts, ended or not.
    let mut newest: HashMap<Entry, u64> = HashMap::new();
    let mut unchecked = 0;
    for (edge, scope, _) in scopes {
        let (label, _) = edge.node();
        let value = PropertyValue::from(scope.as_str());
        for source in engine.find_nodes_by_property(label, "scope", &value) {
            let Ok((source_ended, source_ok, entry)) = engine.with_node(source, |node| {
                (ended(node), checkable(node, size), entry(node))
            }) else {
                continue;
            };
            if label == FACT {
                let id = newest.entry(entry).or_default();
                *id = (*id).max(source.as_u64());
            }
            if *edge == Checked::Replaces && source_ended {
                continue;
            }
            for id in engine.get_outgoing_edges_with_label(source, edge.label()) {
                // A deleted edge can stay in the list until compaction.
                let Ok(found) = engine.get_edge(id) else {
                    continue;
                };
                let Ok(Some(target_ok)) = engine.with_node(found.target, |node| {
                    (node.label.to_string() == label && text(node, "scope") == Some(scope.as_str()))
                        .then(|| checkable(node, size))
                }) else {
                    continue;
                };
                if source_ok && target_ok {
                    audited.insert(id.as_u64(), (*edge, source, found.target));
                } else {
                    unchecked += 1;
                }
            }
        }
    }
    let mut polygraph = Polygraph::new(engine);
    for (edge, _, threshold) in scopes {
        polygraph.add_rule(
            edge.label(),
            PolygraphRule::RequiresHighSimilarity(f32::from(*threshold) / 1000.0),
        );
    }
    let mut flagged = Vec::new();
    for found in polygraph.investigate(EMBEDDING)? {
        let Some(&(edge, source, target)) = audited.get(&found.edge_id.as_u64()) else {
            continue;
        };
        let threshold = scopes
            .iter()
            .find(|(checked, _, _)| *checked == edge)
            .map_or(0, |(_, _, threshold)| *threshold);
        // The kernel decides. Its rounding is never looser than the engine.
        if !audit_flag(permille(found.actual_similarity), threshold) {
            continue;
        }
        // A clear can retract a node while Polygraph reads.
        let Ok((source_ended, key)) = engine.with_node(source, |node| {
            (ended(node), text(node, "key").map(str::to_owned))
        }) else {
            continue;
        };
        if edge != Checked::Contradicts {
            // An entry that came back after it ended had its mistake fixed,
            // even when it ended again since, on purpose or by a right end.
            let Ok(entry) = engine.with_node(target, entry) else {
                continue;
            };
            if newest.get(&entry).is_some_and(|id| *id > target.as_u64()) {
                continue;
            }
        }
        flagged.push(Raw {
            edge,
            source: source.as_u64(),
            target: target.as_u64(),
            head: (edge == Checked::Ends && source_ended)
                .then(|| head(engine, source))
                .flatten(),
            similarity: found.actual_similarity,
            threshold,
            origin: (edge == Checked::Replaces).then(|| {
                if key.as_deref().is_some_and(|key| key.starts_with(PASS_KEY)) {
                    Origin::Pass
                } else {
                    Origin::Edit
                }
            }),
        });
    }
    Ok((flagged, audited.len(), unchecked))
}

/// The edit that undoes the flagged edge `raw` from `from` to `to`, and why.
/// `current` holds the current entries of each block of the facts.
fn suggest(
    raw: &Raw,
    from: &Recalled,
    to: &Recalled,
    current: &BTreeMap<String, Vec<String>>,
) -> (Option<MemoryOp>, &'static str) {
    let restore = |why: &'static str| {
        let Some(block) = to.block.as_deref().filter(|block| guarded(block)) else {
            return (None, WHY_UNGUARDED);
        };
        let text = without_date(&to.text);
        let taken = current
            .get(block)
            .is_some_and(|entries| entries.iter().any(|entry| same_fact(entry, &text)));
        if taken {
            return (None, WHY_SAME_KEY);
        }
        let op = MemoryOp::Add {
            block: block.to_owned(),
            text,
        };
        (Some(op), why)
    };
    match (raw.edge, raw.origin) {
        (Checked::Ends, _) => restore(WHY_RESTORE),
        (Checked::Replaces, Some(Origin::Pass)) => (None, WHY_PASS),
        (Checked::Replaces, _) if same_fact(&to.text, &from.text) => (None, WHY_SAME_KEY),
        (Checked::Replaces, _) => restore(WHY_KEEP_BOTH),
        (Checked::Contradicts, _) => (None, WHY_FINDINGS),
    }
}

impl AletheiaStores {
    /// The edges of the scopes of `audit` whose two ends share less meaning
    /// than their rule asks, the newest edge first.
    ///
    /// An edge whose ended entry came back to its block later, as the owner
    /// or an edit restored it, is no flag: its mistake is fixed, even when
    /// the entry ended again since.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn audit(&self, audit: &Audit) -> Result<Audited, AgentError> {
        let size = usize::try_from(self.embedder.dimensions()).unwrap_or(usize::MAX);
        let scopes: Vec<(Checked, String, u16)> = Checked::ALL
            .into_iter()
            .map(|edge| {
                let scope = match edge {
                    Checked::Ends | Checked::Replaces => &audit.scopes.facts,
                    Checked::Contradicts => &audit.scopes.research,
                };
                (edge, scope.as_str().to_owned(), threshold_of(edge, audit))
            })
            .collect();
        let (raw, checked, unchecked) = self
            .db
            .with_engine("explore_audit", move |engine| read(engine, &scopes, size))
            .await
            .map_err(|e| agent(&e))?;
        let current = self.current_entries(audit).await?;
        let nodes = self.flag_nodes(&raw, &audit.scopes).await?;
        let mut flags: Vec<Flag> = Vec::with_capacity(raw.len());
        let mut seen: BTreeSet<(Option<String>, String)> = BTreeSet::new();
        let mut ordered = raw;
        // The newest edge first, by the time of the node that it starts at.
        ordered.sort_by(|a, b| {
            let at = |raw: &Raw| nodes.get(&raw.source).map_or(0, |hit| hit.at_ms);
            at(b)
                .cmp(&at(a))
                .then_with(|| b.source.cmp(&a.source))
                .then_with(|| b.target.cmp(&a.target))
        });
        for raw in ordered {
            let (Some(from), Some(to)) = (nodes.get(&raw.source), nodes.get(&raw.target)) else {
                continue;
            };
            // An edge of a fact that left the memory, or of an entry that
            // is back in it, says nothing of the memory now. The read of
            // the engine finds most restores. This check finds one that
            // came after that read.
            if raw.edge == Checked::Replaces && !from.current {
                continue;
            }
            if raw.edge != Checked::Contradicts {
                let normal_to = normal(&to.text);
                let back = to
                    .block
                    .as_ref()
                    .and_then(|block| current.get(block))
                    .is_some_and(|entries| entries.iter().any(|entry| normal(entry) == normal_to));
                if back || !seen.insert((to.block.clone(), normal_to)) {
                    continue;
                }
            }
            let (suggest, why) = suggest(&raw, from, to, &current);
            let mut from = from.clone();
            from.score = raw.similarity;
            let mut to = to.clone();
            to.score = raw.similarity;
            flags.push(Flag {
                edge: raw.edge,
                from,
                to,
                by: raw.head.and_then(|head| nodes.get(&head)).cloned(),
                similarity: raw.similarity,
                threshold: f32::from(raw.threshold) / 1000.0,
                origin: raw.origin,
                suggest,
                why,
            });
        }
        let more = flags.len().saturating_sub(audit.limit);
        flags.truncate(audit.limit);
        Ok(Audited {
            flags,
            more,
            checked,
            unchecked,
        })
    }

    /// The current entries of each block of the facts scope of `audit`.
    async fn current_entries(
        &self,
        audit: &Audit,
    ) -> Result<BTreeMap<String, Vec<String>>, AgentError> {
        Ok(MemoryStore::load(self, &audit.scopes.facts)
            .await?
            .into_iter()
            .map(|block| (block.label, block.entries))
            .collect())
    }

    /// The hit of each node that a flag of `raw` names, as `keep` gives it
    /// for any time. The head of a chain must be current. A node that went,
    /// or that is not of its scope, has no hit.
    async fn flag_nodes(
        &self,
        raw: &[Raw],
        scopes: &Recall,
    ) -> Result<BTreeMap<u64, Recalled>, AgentError> {
        let mut wanted: Vec<(u64, RecallKind, Window)> = Vec::new();
        for raw in raw {
            let (_, kind) = raw.edge.node();
            wanted.push((raw.source, kind, Window::Ever));
            wanted.push((raw.target, kind, Window::Ever));
            if let Some(head) = raw.head {
                wanted.push((head, kind, Window::Now));
            }
        }
        let scopes = scopes.clone();
        self.db
            .read(move |tx| {
                let mut hits = BTreeMap::new();
                for (id, kind, window) in wanted {
                    if hits.contains_key(&id) {
                        continue;
                    }
                    let node = match tx.get_node(id) {
                        Ok(node) => node,
                        // A clear can retract a node after the engine read it.
                        Err(error) if error.kind() == DbErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    };
                    if let Some(hit) = keep(&node, 0.0, window, &scopes, &[kind]) {
                        hits.insert(id, hit);
                    }
                }
                Ok::<_, AletheiaDbError>(hits)
            })
            .await
            .map_err(|e| agent(&e))
    }
}

#[cfg(test)]
mod tests;
