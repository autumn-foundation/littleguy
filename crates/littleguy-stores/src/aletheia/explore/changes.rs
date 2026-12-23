//! `changes`: what changed in the memory between two times (ADR
//! `changes-between-two-times`).
//!
//! The store keeps each version of an entry as a node of its own, with the
//! time it was added and the time it ended. So the view compares what the
//! memory held at `since` with what it held at `until`, by the as-of rule
//! of `recall`:
//!
//! - `added`: an entry that the memory held at `until` only.
//! - `ended`: an entry that the memory held at `since` only.
//! - `changed`: one entry with two versions, the one held at `since` and
//!   the one held at `until`. The new version names the old one in
//!   `replaces`, through any versions that came and went between the two. A
//!   note, an idea, a goal, a skill or a script that went and came back
//!   under its name is one entry too.
//!
//! An entry that went and came back with the same words is no change, and
//! neither is a new date or one more episode on the same words.
//!
//! The view runs on the store, not on a copy, and through no engine. The
//! temporal diff of AletheiaDB compares transaction times, which a copy
//! cannot set. It also gives a replaced fact as two changes with no link.
//!
//! The view covers what the memory holds as entries: facts, notes, ideas,
//! goals, skills and scripts. An episode is one op, not an entry, and a
//! finding or a page is research, so they stay out.

use std::collections::{HashMap, HashSet};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb::{self, NodeId, PropertyValue};
use autumn_plugin_aletheiadb::{AletheiaDbError, ErrorKind as DbErrorKind};
use littleguy_core::changes::{Fate, differ, fate, words};
use littleguy_core::recall_window::Window;

use super::super::graph::{int, text};
use super::super::recall::{NOTE_EXCERPT, keep, scope_of};
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, refuse};

/// The kinds that the view compares.
pub const KINDS: [RecallKind; 6] = [
    RecallKind::Fact,
    RecallKind::Note,
    RecallKind::Idea,
    RecallKind::Goal,
    RecallKind::Skill,
    RecallKind::Script,
];

/// One `changes` query.
#[derive(Debug, Clone)]
pub struct Changes {
    /// The scopes of the memory. Its query, limit, kinds and time are not
    /// read.
    pub scopes: Recall,
    /// The first time, in epoch milliseconds.
    pub since_ms: i64,
    /// The second time, in epoch milliseconds, after the first.
    pub until_ms: i64,
    /// The most rows of each list.
    pub limit: usize,
}

/// The rows of one list, the newest change first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed<T> {
    /// The rows, at most the limit.
    pub rows: Vec<T>,
    /// The rows past the limit.
    pub more: usize,
}

impl<T> Default for Listed<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            more: 0,
        }
    }
}

/// An entry that the memory held at the first time only.
#[derive(Debug, Clone, PartialEq)]
pub struct Ended {
    /// The entry.
    pub entry: Recalled,
    /// When the memory last held it in these words, in epoch milliseconds.
    pub ended_ms: i64,
    /// The newer fact that made it false, when the conflict check ended it.
    pub ended_by: Option<String>,
}

/// An entry with one version at each of the two times.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    /// The version held at the first time.
    pub from: Recalled,
    /// The version held at the second time.
    pub to: Recalled,
}

/// A row of the store, before the answer picks its parts.
#[derive(Debug)]
struct Row {
    ended: Ended,
    /// The whole text. The row of a long note holds only its start.
    full: String,
}

/// The two versions of one entry. A long text shows the part that differs,
/// not its start, which both versions can share.
fn pair(from: Row, to: Row) -> Changed {
    let (old, new) = differ(&from.full, &to.full, NOTE_EXCERPT);
    let (mut from, mut to) = (from.ended.entry, to.ended.entry);
    if from.kind != RecallKind::Fact {
        (from.text, to.text) = (old, new);
    }
    Changed { from, to }
}

/// The answer of `changes`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Diff {
    /// The entries that the memory held at the first time.
    pub held_since: usize,
    /// The entries that the memory held at the second time: those of the
    /// first, plus `added`, less `ended`.
    pub held_until: usize,
    /// The entries of `held_since` whose add time is not known, and whose
    /// record is newer than the first time. They may be newer too.
    pub undated: usize,
    /// The versions that came and went between the two times.
    pub passed: usize,
    /// The entries that came.
    pub added: Listed<Recalled>,
    /// The entries that went.
    pub ended: Listed<Ended>,
    /// The entries that read differently.
    pub changed: Listed<Changed>,
}

/// A version that came, went or passed, as the scan read it.
#[derive(Debug, Clone)]
struct Version {
    id: u64,
    kind: RecallKind,
    fate: Fate,
    /// The block of a fact, or the name of any other kind.
    place: Option<String>,
    /// The text, with no date and no episodes for a fact.
    words: String,
    /// When it came, or when it went.
    at: i64,
    replaces: Option<u64>,
}

/// What the scan of the store gives.
#[derive(Debug, Default)]
struct Scan {
    stayed: usize,
    undated: usize,
    versions: Vec<Version>,
}

/// The changes by node id, before their rows are read. Each list is newest
/// first.
#[derive(Debug, Default, PartialEq, Eq)]
struct Sorted {
    added: Vec<u64>,
    ended: Vec<u64>,
    changed: Vec<(u64, u64)>,
}

/// Reads each version of `scopes` that `since..=until` touches.
fn scan(
    engine: &aletheiadb::AletheiaDB,
    scopes: &[(RecallKind, String)],
    since: i64,
    until: i64,
) -> Scan {
    let mut found = Scan::default();
    for (kind, scope) in scopes {
        let value = PropertyValue::from(scope.as_str());
        for node in engine.find_nodes_by_property(kind.label(), "scope", &value) {
            // A clear can retract a node after the engine listed it.
            if let Ok(Some(version)) = read(engine, node, *kind, (since, until), &mut found) {
                found.versions.push(version);
            }
        }
    }
    found
}

/// The version of `node` when it came, went or passed in `span`. A version
/// that stayed only counts in `found`.
fn read(
    engine: &aletheiadb::AletheiaDB,
    node: NodeId,
    kind: RecallKind,
    (since, until): (i64, i64),
    found: &mut Scan,
) -> Result<Option<Version>, aletheiadb::Error> {
    engine.with_node(node, |node| {
        let int = |key: &str| node.get_property(key).and_then(PropertyValue::as_int);
        let string = |key: &str| node.get_property(key).and_then(PropertyValue::as_str);
        let added = int("added_ms").unwrap_or(0);
        let ended = int("ended_ms");
        let undated = node
            .get_property("undated")
            .and_then(PropertyValue::as_bool)
            .unwrap_or(false);
        let fate = fate(since, until, added, undated, ended);
        if matches!(fate, Fate::Stayed | Fate::Went) && undated && added > since {
            found.undated += 1;
        }
        match fate {
            Fate::Absent => return None,
            Fate::Stayed => {
                found.stayed += 1;
                return None;
            }
            Fate::Came | Fate::Went | Fate::Passed => {}
        }
        let place = if kind == RecallKind::Fact {
            string("block")
        } else {
            string("name")
        };
        Some(Version {
            id: node.id.as_u64(),
            kind,
            fate,
            place: place.map(str::to_owned),
            words: match string("text").unwrap_or_default() {
                entry if kind == RecallKind::Fact => words(entry),
                text => text.to_owned(),
            },
            at: if fate == Fate::Went {
                ended.unwrap_or(until)
            } else {
                added
            },
            replaces: int("replaces").and_then(|id| u64::try_from(id).ok()),
        })
    })
}

/// The version of `versions` that went and that `came` stands for now,
/// through the versions that passed between them.
fn origin<'a>(came: &Version, versions: &HashMap<u64, &'a Version>) -> Option<&'a Version> {
    let mut at = came.id;
    let mut next = came.replaces;
    while let Some(id) = next {
        // A version replaces an older node, so the walk ends.
        if id >= at {
            return None;
        }
        let old = versions.get(&id)?;
        if old.fate == Fate::Went {
            return Some(old);
        }
        at = id;
        next = old.replaces;
    }
    None
}

/// Sorts `versions` into entries that came, went and changed.
fn sort(versions: &[Version]) -> Sorted {
    let by_id: HashMap<u64, &Version> = versions.iter().map(|v| (v.id, v)).collect();
    let of = |fate: Fate| {
        let mut list: Vec<&Version> = versions.iter().filter(|v| v.fate == fate).collect();
        list.sort_by_key(|v| std::cmp::Reverse((v.at, v.id)));
        list
    };
    let (came, went) = (of(Fate::Came), of(Fate::Went));
    let mut paired: HashSet<u64> = HashSet::new();
    let mut pairs: Vec<(&Version, &Version)> = Vec::new();
    // A link first, then the same words, then the same name. A version
    // that an earlier rule paired is out of the later ones.
    for rule in [Rule::Link, Rule::Words, Rule::Name] {
        for new in &came {
            if paired.contains(&new.id) {
                continue;
            }
            let old = match rule {
                Rule::Link => origin(new, &by_id).filter(|old| !paired.contains(&old.id)),
                Rule::Words | Rule::Name => went
                    .iter()
                    .copied()
                    .find(|old| !paired.contains(&old.id) && rule.joins(old, new)),
            };
            if let Some(old) = old {
                paired.extend([old.id, new.id]);
                pairs.push((old, new));
            }
        }
    }
    // The same words in the same place are no change.
    pairs.retain(|(old, new)| old.words != new.words || old.place != new.place);
    pairs.sort_by_key(|(_, new)| std::cmp::Reverse((new.at, new.id)));
    let alone = |list: Vec<&Version>| {
        list.into_iter()
            .map(|v| v.id)
            .filter(|id| !paired.contains(id))
            .collect()
    };
    Sorted {
        added: alone(came),
        ended: alone(went),
        changed: pairs
            .into_iter()
            .map(|(old, new)| (old.id, new.id))
            .collect(),
    }
}

/// How two versions are known to be one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// The new version replaces the old one.
    Link,
    /// Both say the same words in one place.
    Words,
    /// Both have the name of one note, idea, goal, skill or script.
    Name,
}

impl Rule {
    /// Whether `old` and `new` are one entry by the words or the name.
    fn joins(self, old: &Version, new: &Version) -> bool {
        let place = old.kind == new.kind && old.place.is_some() && old.place == new.place;
        match self {
            Self::Link => false,
            Self::Words => place && old.words == new.words,
            Self::Name => place && old.kind != RecallKind::Fact,
        }
    }
}

/// The first `limit` of `list`, and how many are past it.
fn cut<T>(mut list: Vec<T>, limit: usize) -> (Vec<T>, usize) {
    let more = list.len().saturating_sub(limit);
    list.truncate(limit);
    (list, more)
}

impl AletheiaStores {
    /// What changed in the memory from `since_ms` to `until_ms` of
    /// `asked`.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the first time is not before the second,
    /// and an error when the store cannot read.
    pub async fn changes(&self, asked: &Changes) -> Result<Diff, AgentError> {
        let (since, until) = (asked.since_ms, asked.until_ms);
        if since >= until {
            return Err(refuse("`since` must be before `until`"));
        }
        let scopes: Vec<(RecallKind, String)> = KINDS
            .iter()
            .map(|kind| {
                let scope = scope_of(*kind, &asked.scopes);
                (*kind, scope.as_str().to_owned())
            })
            .collect();
        let found = self
            .db
            .with_engine("explore_changes", move |engine| {
                Ok::<_, aletheiadb::Error>(scan(engine, &scopes, since, until))
            })
            .await
            .map_err(|e| agent(&e))?;
        let count = |fate: Fate| found.versions.iter().filter(|v| v.fate == fate).count();
        let sorted = sort(&found.versions);
        let (added, more_added) = cut(sorted.added, asked.limit);
        let (ended, more_ended) = cut(sorted.ended, asked.limit);
        let (changed, more_changed) = cut(sorted.changed, asked.limit);
        let (old, new): (Vec<u64>, Vec<u64>) = changed.iter().copied().unzip();
        let went = [ended.clone(), old].concat();
        let came = [added.clone(), new].concat();
        let mut then = self.versions_at(&went, since, &asked.scopes).await?;
        let mut later = self.versions_at(&came, until, &asked.scopes).await?;
        Ok(Diff {
            held_since: found.stayed + count(Fate::Went),
            held_until: found.stayed + count(Fate::Came),
            undated: found.undated,
            passed: count(Fate::Passed),
            added: Listed {
                rows: added
                    .iter()
                    .filter_map(|id| later.remove(id))
                    .map(|row| row.ended.entry)
                    .collect(),
                more: more_added,
            },
            ended: Listed {
                rows: ended
                    .iter()
                    .filter_map(|id| then.remove(id))
                    .map(|row| row.ended)
                    .collect(),
                more: more_ended,
            },
            changed: Listed {
                rows: changed
                    .iter()
                    .filter_map(|(old, new)| Some(pair(then.remove(old)?, later.remove(new)?)))
                    .collect(),
                more: more_changed,
            },
        })
    }

    /// The row of each node of `ids` that [`keep`] finds in the memory at
    /// `at`, by its id. A node that a clear retracted is left out.
    async fn versions_at(
        &self,
        ids: &[u64],
        at: i64,
        scopes: &Recall,
    ) -> Result<HashMap<u64, Row>, AgentError> {
        let (ids, scopes) = (ids.to_vec(), scopes.clone());
        self.db
            .read(move |tx| {
                let mut rows = HashMap::with_capacity(ids.len());
                for id in ids {
                    let node = match tx.get_node(id) {
                        Ok(node) => node,
                        Err(error) if error.kind() == DbErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    };
                    if let Some(entry) = keep(&node, 1.0, Window::Then(at), &scopes, &KINDS) {
                        let ended = Ended {
                            entry,
                            ended_ms: int(&node, "ended_ms"),
                            ended_by: text(&node, "ended_by"),
                        };
                        let full = text(&node, "text").unwrap_or_default();
                        rows.insert(id, Row { ended, full });
                    }
                }
                Ok::<_, AletheiaDbError>(rows)
            })
            .await
            .map_err(|e| agent(&e))
    }
}

#[cfg(test)]
mod tests;
