//! Recall: find facts and episodes by meaning, at every time, now or as
//! of a time.
//!
//! [`AletheiaStores::recall`] embeds the query and asks the vector index
//! for the closest nodes. The index holds every fact and episode that has
//! an embedding, the ended facts too. The search asks for more hits than
//! it needs, then keeps those of the right scope, kind and time. When the
//! filter leaves too few, it asks again for twice as many.
//!
//! A recall with no time keeps the ended nodes too, and each hit says if
//! it is current (issue 128). Of each note, idea, goal, skill and script,
//! it shows the closest version and the current version. `connect` keeps
//! only the current nodes ([`Window`]).
//!
//! A recall as of a past time joins two searches:
//!
//! - The live index, with a filter on the times that each node keeps:
//!   `added_ms` and `ended_ms` of a fact, `at_ms` of an episode. An ended
//!   fact keeps its node, so this search reaches back to the first fact.
//!   The move from `memory.db` writes undated facts. [`held`] is the
//!   filter, and it ignores the add time of an undated fact.
//! - The temporal vector index, as of that time. It reads each hit as it
//!   was then, so it also finds a node that a clear retracted since. It
//!   holds the newest snapshots only, and none from before the last change
//!   of embedder (ADR 0047, amended).
//!
//! A node that both searches find counts once, with the higher score.
//!
//! A hit with a score of zero or less shares no meaning with the query.
//! A recall keeps it out, and so does a seed of `connect` ([`alike`]).

use std::collections::{HashMap, HashSet};

use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::{AletheiaTime, ErrorKind as DbErrorKind, NodeView};
use littleguy_core::recall_window::{Window, fits};
use serde_json::Value;

use super::graph::{
    EPISODE, FACT, FINDING, GOAL, IDEA, NOTE, PAGE, SCRIPT, SKILL, flag, int, text,
};
use super::health::Search;
use super::{AletheiaStores, agent};

/// The most hits that one recall returns.
pub const MAX_RECALL: usize = 50;

/// What a recall looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecallKind {
    /// Memory entries, the ones that the blocks hold now and the ones
    /// that an edit replaced or removed.
    Fact,
    /// Episodes: what the assistant answered at the end of an op.
    Episode,
    /// Notes of `memory.db`, each version that the mirror kept (ADR 0050).
    Note,
    /// Ideas of `memory.db`. A current one is open (ADR 0050).
    Idea,
    /// Goals of `memory.db`. A current one is proposed or active (ADR 0050).
    Goal,
    /// Skills. A current one is accepted and loads (ADR 0050).
    Skill,
    /// Scripts of `memory.db`. A current one is accepted (ADR 0050).
    Script,
    /// Answered rows of past `sweep` calls (ADR 0050).
    Finding,
    /// The start of each page that `web_fetch` read (ADR 0050).
    Page,
}

impl RecallKind {
    /// Every kind, in the order a recall lists them.
    pub const ALL: [Self; 5] = [
        Self::Fact,
        Self::Episode,
        Self::Note,
        Self::Idea,
        Self::Goal,
    ];

    /// The node label of the kind.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Fact => FACT,
            Self::Episode => EPISODE,
            Self::Note => NOTE,
            Self::Idea => IDEA,
            Self::Goal => GOAL,
            Self::Skill => SKILL,
            Self::Script => SCRIPT,
            Self::Finding => FINDING,
            Self::Page => PAGE,
        }
    }

    /// Whether the kind keeps a new node for each version of one named
    /// item. Each fact, finding and page is its own item.
    const fn versioned(self) -> bool {
        matches!(
            self,
            Self::Note | Self::Idea | Self::Goal | Self::Skill | Self::Script
        )
    }

    /// The kind of a node label.
    fn of(label: &str) -> Option<Self> {
        match label {
            FACT => Some(Self::Fact),
            EPISODE => Some(Self::Episode),
            NOTE => Some(Self::Note),
            IDEA => Some(Self::Idea),
            GOAL => Some(Self::Goal),
            SKILL => Some(Self::Skill),
            SCRIPT => Some(Self::Script),
            FINDING => Some(Self::Finding),
            PAGE => Some(Self::Page),
            _ => None,
        }
    }
}

/// One recall query.
#[derive(Debug, Clone)]
pub struct Recall {
    /// The memory scope of the facts, `agent:<id>` in the engine.
    pub facts: MemoryScope,
    /// The scope of the episode log, `agent:<id>:episodes` in the engine.
    pub episodes: MemoryScope,
    /// The scope of the mirrored notes, `agent:<id>:notes`.
    pub notes: MemoryScope,
    /// The scope of the mirrored ideas and goals, `agent:<id>:plans`.
    pub plans: MemoryScope,
    /// The scope of the mirrored skills and scripts, `agent:<id>:skills`.
    pub skills: MemoryScope,
    /// The scope of the kept findings and pages, `agent:<id>:research`.
    pub research: MemoryScope,
    /// The words to search by.
    pub query: String,
    /// The most hits, from 1 to [`MAX_RECALL`].
    pub limit: usize,
    /// The kinds to return. Empty means all.
    pub kinds: Vec<RecallKind>,
    /// The time to search: every time (the ended nodes too), now, or the
    /// memory as it was at a past time.
    pub window: Window,
    /// Whether the recall follows the entities of its best facts (ADR
    /// `memory-is-an-entity-graph`). The conflict check turns it off.
    pub expand: bool,
}

/// One hit of a recall.
#[derive(Debug, Clone, PartialEq)]
pub struct Recalled {
    /// What the hit is.
    pub kind: RecallKind,
    /// The text of the entry or the episode, or the start of a note.
    pub text: String,
    /// The block of a fact.
    pub block: Option<String>,
    /// The name of a note, a skill or a script, the number of an idea or a
    /// goal, the label of a finding or the URL of a page.
    pub name: Option<String>,
    /// The similarity, higher is closer.
    pub score: f32,
    /// When the entry was added, or when the op of the episode ended, in
    /// epoch milliseconds.
    pub at_ms: i64,
    /// Whether the hit is still in the memory now. A fact that an edit
    /// replaced or removed is not. An old version of a note, idea, goal,
    /// skill or script is not. An episode that a clear removed is not.
    pub current: bool,
    /// Whether the add time of a fact is not known. The move from
    /// `memory.db` writes an undated fact: it was added at or before
    /// `at_ms`.
    pub undated: bool,
    /// The quote and the support grade of a finding (ADR
    /// `a-finding-quotes-its-source`). `None` for every other kind.
    pub grounding: Option<Grounding>,
    /// How the graph reached the hit. `None` for a hit of the vectors.
    pub via: Option<Via>,
}

/// How the entity graph reached a hit of a recall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Via {
    /// The name of the entity that links the hit to its seed.
    pub entity: String,
    /// The text of the seed: the fact of the vectors that named the entity.
    pub seed: String,
    /// Whether the hit is an outside fact.
    pub outside: bool,
}

/// How a finding is grounded in its source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grounding {
    /// The verbatim quote of the source, when the row had one.
    pub quote: Option<String>,
    /// The grade of the judge: `full`, `partial`, `none`, `contradicted`
    /// or `unchecked`. `None` before the support pass reads it.
    pub support: Option<String>,
    /// What the quote leaves out, for a `partial` grade.
    pub missing: Option<String>,
    /// Whether another finding of the same sweep contradicts it.
    pub disputed: bool,
}

impl AletheiaStores {
    /// The facts and episodes of the scopes of `recall` closest to
    /// `recall.query`.
    ///
    /// # Errors
    ///
    /// Returns an error when the query is empty, the embedder fails, or
    /// the store cannot read.
    pub async fn recall(&self, recall: &Recall) -> Result<Vec<Recalled>, AgentError> {
        let query = recall.query.trim();
        if query.is_empty() {
            return Err(AgentError::new(
                ErrorKind::Tool,
                "recall needs a query: the words to search by",
            ));
        }
        let limit = recall.limit.clamp(1, MAX_RECALL);
        let kinds = if recall.kinds.is_empty() {
            RecallKind::ALL.to_vec()
        } else {
            recall.kinds.clone()
        };
        let vectors = self.embedder.embed(&[query.to_owned()]).await?;
        let Some(embedding) = vectors.into_iter().next() else {
            return Err(AgentError::new(
                ErrorKind::Unavailable,
                "the embedder answered no vector",
            ));
        };
        let label = match kinds.as_slice() {
            [kind] => Some(kind.label()),
            _ => None,
        };
        let window = recall.window;
        let past = match window {
            Window::Then(then) if self.history_from_ms().is_some_and(|from| then >= from) => {
                Some(then)
            }
            _ => None,
        };
        // Other scopes, kinds and times share the index, so ask for more.
        let mut want = limit * 4 + 16;
        loop {
            let search = Search {
                embedding: embedding.clone(),
                k: want,
                label,
                as_of: None,
            };
            let hits = self
                .db
                .semantic_search(search)
                .await
                .map_err(|e| agent(&e))?;
            let mut exhausted = hits.len() < want || hits.iter().any(|hit| !alike(hit.score));
            let mut found: Vec<(u64, Recalled)> = hits
                .into_iter()
                .filter(|hit| alike(hit.score))
                .filter_map(|hit| {
                    keep(&hit.node, hit.score, window, recall, &kinds)
                        .map(|kept| (hit.node.id, kept))
                })
                .collect();
            if let Some(then) = past {
                let (then_found, then_exhausted) = self
                    .recall_then(&embedding, want, then, recall, &kinds)
                    .await?;
                exhausted &= then_exhausted;
                found = merge(found, then_found);
            }
            let mut found = closest_versions(found);
            if found.len() >= limit || exhausted || want >= MAX_SEARCH {
                #[cfg(feature = "entity-graph")]
                if recall.expand {
                    found = self.expand(found, recall, &kinds, limit).await?;
                }
                found.truncate(limit);
                return Ok(found.into_iter().map(|(_, hit)| hit).collect());
            }
            want = (want * 2).min(MAX_SEARCH);
        }
    }

    /// The hits of the temporal vector index as of `then`, each read as it
    /// was then, and whether the index has no more of them.
    async fn recall_then(
        &self,
        embedding: &[f32],
        want: usize,
        then: i64,
        recall: &Recall,
        kinds: &[RecallKind],
    ) -> Result<(Vec<(u64, Recalled)>, bool), AgentError> {
        let at =
            AletheiaTime::from_unix_micros(then.saturating_mul(1_000)).map_err(|e| agent(&e))?;
        // The engine refuses a label filter with as_of, so `keep` filters.
        let search = Search {
            embedding: embedding.to_vec(),
            k: want,
            label: None,
            as_of: Some(at),
        };
        let hits = match self.db.semantic_search(search).await {
            Ok(hits) => hits,
            // A snapshot can hold a node that a write retracted just before
            // `then`. The live search still answers, so skip this one.
            Err(error) if error.kind() == DbErrorKind::NotFound => {
                tracing::warn!(%error, "the as-of search read a node that was gone then");
                return Ok((Vec::new(), true));
            }
            Err(error) => return Err(agent(&error)),
        };
        let exhausted = hits.len() < want || hits.iter().any(|hit| !alike(hit.score));
        let kept: Vec<(u64, Recalled)> = hits
            .into_iter()
            .filter(|hit| alike(hit.score))
            .filter_map(|hit| {
                keep(&hit.node, hit.score, Window::Then(then), recall, kinds)
                    .map(|kept| (hit.node.id, kept))
            })
            .collect();
        // The node as it was then does not say whether it is still here.
        let ids: Vec<u64> = kept.iter().map(|(id, _)| *id).collect();
        let current = self
            .db
            .read(move |tx| {
                ids.into_iter()
                    .map(|id| match tx.get_node(id) {
                        Ok(node) => Ok(Some(
                            node.properties.get("ended_ms").and_then(Value::as_i64),
                        )),
                        Err(error) if error.kind() == DbErrorKind::NotFound => Ok(None),
                        Err(error) => Err(error),
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .await
            .map_err(|e| agent(&e))?;
        let kept = kept
            .into_iter()
            .zip(current)
            .filter_map(|((id, mut hit), now)| {
                // Replay may have learned the end after the snapshot.
                let ended = now.flatten();
                hit.current = now == Some(None);
                fits(Window::Then(then), hit.at_ms, hit.undated, ended).then_some((id, hit))
            })
            .collect();
        Ok((kept, exhausted))
    }

    /// The node ids and hits of the `limit` current nodes closest to
    /// `embedding` that fit the scopes of `recall` and one of `kinds`.
    /// It searches now, so it ignores `recall.window`.
    #[cfg(any(feature = "semantic-reasoning", feature = "explore"))]
    pub(super) async fn nearest(
        &self,
        embedding: &[f32],
        recall: &Recall,
        kinds: &[RecallKind],
        limit: usize,
    ) -> Result<Vec<(u64, Recalled)>, AgentError> {
        let label = match kinds {
            [kind] => Some(kind.label()),
            _ => None,
        };
        // Other scopes, kinds and times share the index, so ask for more.
        let mut want = limit * 4 + 16;
        loop {
            let search = Search {
                embedding: embedding.to_vec(),
                k: want,
                label,
                as_of: None,
            };
            let hits = self
                .db
                .semantic_search(search)
                .await
                .map_err(|e| agent(&e))?;
            let exhausted = hits.len() < want || hits.iter().any(|hit| !alike(hit.score));
            let found: Vec<(u64, Recalled)> = hits
                .into_iter()
                .filter(|hit| alike(hit.score))
                .filter_map(|hit| {
                    keep(&hit.node, hit.score, Window::Now, recall, kinds).map(|r| (hit.node.id, r))
                })
                .take(limit)
                .collect();
            if found.len() == limit || exhausted || want >= MAX_SEARCH {
                return Ok(found);
            }
            want = (want * 2).min(MAX_SEARCH);
        }
    }
}

/// Whether a hit of `score` shares meaning with the query. A score of
/// zero or less shares none. For example, the hashing embedder gives zero
/// to two texts with no common word. A recall keeps such a hit out, so the
/// model does not get an unrelated fact (issue 130). The index gives the
/// closest nodes first, so such a hit also ends the search.
const fn alike(score: f32) -> bool {
    score > 0.0
}

/// The most nodes that one search asks the index for.
pub(super) const MAX_SEARCH: usize = 4_096;

/// The hits of `live` and `then` by node, each once with its higher score,
/// closest first. A hit of both keeps what the live index read.
fn merge(live: Vec<(u64, Recalled)>, then: Vec<(u64, Recalled)>) -> Vec<(u64, Recalled)> {
    let mut all = live;
    let mut at: HashMap<u64, usize> = all
        .iter()
        .enumerate()
        .map(|(n, (id, _))| (*id, n))
        .collect();
    for (id, hit) in then {
        if let Some(&n) = at.get(&id) {
            all[n].1.score = all[n].1.score.max(hit.score);
        } else {
            at.insert(id, all.len());
            all.push((id, hit));
        }
    }
    all.sort_by(|(_, a), (_, b)| b.score.total_cmp(&a.score));
    all
}

/// `hits`, closest first. Of each versioned item, it keeps the closest
/// version and the current version. Without this, the old versions of one
/// goal can fill the limit of a recall with no time. The current version
/// stays, so an old version cannot hide a goal that is still active.
fn closest_versions(mut hits: Vec<(u64, Recalled)>) -> Vec<(u64, Recalled)> {
    hits.sort_by(|(_, a), (_, b)| b.score.total_cmp(&a.score));
    let mut seen = HashSet::new();
    hits.retain(|(_, hit)| match &hit.name {
        Some(name) if hit.kind.versioned() => seen.insert((hit.kind, name.clone())) || hit.current,
        _ => true,
    });
    hits
}

/// The scope of `recall` that holds the nodes of `kind`.
pub(super) const fn scope_of(kind: RecallKind, recall: &Recall) -> &MemoryScope {
    match kind {
        RecallKind::Fact => &recall.facts,
        RecallKind::Episode => &recall.episodes,
        RecallKind::Note => &recall.notes,
        RecallKind::Idea | RecallKind::Goal => &recall.plans,
        RecallKind::Skill | RecallKind::Script => &recall.skills,
        RecallKind::Finding | RecallKind::Page => &recall.research,
    }
}

/// The hit that `node` gives `recall` in `window`, or `None` when its
/// scope, its kind or its time does not fit. The scopes come from
/// `recall`, the time from `window` only.
pub(super) fn keep(
    node: &NodeView,
    score: f32,
    window: Window,
    recall: &Recall,
    kinds: &[RecallKind],
) -> Option<Recalled> {
    let kind = RecallKind::of(&node.label)?;
    let wanted = scope_of(kind, recall);
    if !kinds.contains(&kind) || text(node, "scope").as_deref() != Some(wanted.as_str()) {
        return None;
    }
    let ended = node.properties.get("ended_ms").and_then(Value::as_i64);
    let at_ms = match kind {
        RecallKind::Episode => int(node, "at_ms"),
        _ => int(node, "added_ms"),
    };
    let undated = flag(node, "undated");
    fits(window, at_ms, undated, ended).then(|| Recalled {
        kind,
        text: excerpt(kind, text(node, "text").unwrap_or_default()),
        block: text(node, "block"),
        name: text(node, "name"),
        score,
        at_ms,
        current: ended.is_none(),
        undated,
        grounding: (kind == RecallKind::Finding).then(|| Grounding {
            quote: text(node, "quote"),
            support: text(node, "support"),
            missing: text(node, "missing"),
            disputed: flag(node, "disputed"),
        }),
        via: None,
    })
}

/// The most characters of a mirrored node that a hit shows.
/// None has a size limit, so a hit shows its start, and the read tool of
/// its kind reads the rest.
pub const NOTE_EXCERPT: usize = 400;

/// `text` as a hit of `kind` shows it.
fn excerpt(kind: RecallKind, text: String) -> String {
    let mirrored = !matches!(kind, RecallKind::Fact | RecallKind::Episode);
    if !mirrored || text.chars().count() <= NOTE_EXCERPT {
        return text;
    }
    let mut start: String = text.chars().take(NOTE_EXCERPT).collect();
    start.push('…');
    start
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 130: only a score above zero shares meaning.
    #[test]
    fn only_a_score_above_zero_is_alike() {
        assert!(alike(f32::MIN_POSITIVE));
        assert!(alike(1.0));
        for score in [0.0, -0.0, -0.5, f32::NAN, f32::NEG_INFINITY] {
            assert!(!alike(score), "{score}");
        }
    }

    fn hit(text: &str, score: f32, current: bool) -> Recalled {
        Recalled {
            kind: RecallKind::Fact,
            text: text.to_owned(),
            block: None,
            name: None,
            score,
            at_ms: 0,
            current,
            undated: false,
            grounding: None,
            via: None,
        }
    }

    #[test]
    fn a_node_of_both_searches_counts_once_with_its_higher_score() {
        let live = vec![(1, hit("tea", 0.5, false)), (2, hit("coffee", 0.4, true))];
        let then = vec![(1, hit("tea", 0.9, true)), (3, hit("water", 0.7, false))];
        let merged = merge(live, then);
        let ids: Vec<u64> = merged.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, vec![1, 3, 2], "closest first");
        assert!((merged[0].1.score - 0.9).abs() < f32::EPSILON);
        assert!(!merged[0].1.current, "the live read decides");
    }

    fn named(kind: RecallKind, name: &str, score: f32) -> Recalled {
        Recalled {
            kind,
            name: Some(name.to_owned()),
            ..hit(name, score, false)
        }
    }

    #[test]
    fn a_versioned_item_shows_its_closest_and_its_current_version() {
        let current = Recalled {
            current: true,
            ..named(RecallKind::Note, "dentist", 0.1)
        };
        let hits = vec![
            (1, named(RecallKind::Note, "dentist", 0.3)),
            (8, current),
            (2, named(RecallKind::Note, "dentist", 0.8)),
            (3, named(RecallKind::Goal, "dentist", 0.5)),
            (4, named(RecallKind::Finding, "cove", 0.4)),
            (5, named(RecallKind::Finding, "cove", 0.6)),
            (6, hit("tea", 0.7, true)),
            (7, hit("tea", 0.2, false)),
        ];
        let ids: Vec<u64> = closest_versions(hits).iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids,
            vec![2, 6, 5, 3, 4, 7, 8],
            "closest first; two versions of the note, each finding and each fact"
        );
    }

    #[test]
    fn a_merge_of_nothing_is_empty() {
        assert_eq!(merge(Vec::new(), Vec::new()), Vec::new());
    }
}
