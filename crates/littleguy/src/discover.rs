//! The input, the paging, the schema and the meaning search of a discover
//! tool: `discover_tools` (ADR `tools-behind-a-catalog`) and
//! `discover_skills` (ADR `skills-behind-a-catalog`). Each feature builds
//! alone, so the two tools share this module and not one of their own.
//!
//! A discover call ranks by the words, and by the meaning when the mirror
//! of AletheiaDB holds the items (ADR `catalogs-search-by-meaning`). A
//! [`ByMeaning`] asks a [`Meaning`] for the closest names and keeps each
//! answer for its query a short while. So the next page of one query lists
//! the same order, and a page costs no second embedder call.
//!
//! The mirror fills in the background, so an answer can miss an item that
//! it gains later. So the cache keeps an answer for [`CACHE_TTL`] only,
//! keeps no empty answer, and keys each answer by a digest of the items.
//! A changed item then asks the search again at once.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::model::BoxFuture;
use littleguy_core::catalog::{self as kernel, DEFAULT_LIMIT, MAX_LIMIT, MEANING_HITS};
use serde_json::{Value, json};

/// Finds the items closest to a query by meaning.
pub trait Meaning: Send + Sync + Debug {
    /// The names closest to `query`, best first, at most `limit`. `None`
    /// when the search cannot run, such as when the embedder fails. The
    /// discover call then ranks by the words alone.
    fn closest<'a>(&'a self, query: &'a str, limit: usize) -> BoxFuture<'a, Option<Vec<String>>>;
}

/// The most queries that a [`ByMeaning`] keeps. A full cache starts again.
pub const CACHED_QUERIES: usize = 64;

/// How long a [`ByMeaning`] keeps one answer. The pages of one query come
/// within a few model rounds, and the mirror is level within a minute of a
/// load. Only the mirror of AletheiaDB searches by meaning.
#[cfg(any(feature = "aletheia", test))]
pub const CACHE_TTL: Duration = Duration::from_secs(60);

/// The meaning order of a discover tool, with each answer kept by query.
#[derive(Debug)]
pub struct ByMeaning {
    /// The search.
    meaning: Arc<dyn Meaning>,
    /// The time and the names of each answer, by its query, its names and
    /// the digest of its items.
    cache: Mutex<BTreeMap<String, (Instant, Vec<String>)>>,
    /// How long one answer stays.
    ttl: Duration,
}

impl ByMeaning {
    /// The meaning order of `meaning`. Only the mirror of AletheiaDB
    /// searches by meaning.
    #[cfg(any(feature = "aletheia", test))]
    #[must_use]
    pub fn new(meaning: Arc<dyn Meaning>) -> Self {
        Self {
            meaning,
            cache: Mutex::new(BTreeMap::new()),
            ttl: CACHE_TTL,
        }
    }

    /// The order with each answer kept for `ttl`.
    #[cfg(test)]
    #[must_use]
    pub const fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// The positions of `names` closest to `query`, best first, at most
    /// [`MEANING_HITS`]. A query with no word, a failed search or a name
    /// that is not in `names` gives no position.
    ///
    /// `digest` sums up the text of the items, such as an FNV hash of each
    /// description. The cache key holds the query, `names` and `digest`.
    /// So a new or a changed tool or skill asks the search again, and a
    /// page of one query over the same items reads the cache.
    pub async fn order(&self, query: &str, names: &[&str], digest: u64) -> Vec<usize> {
        if !kernel::has_words(query) {
            return Vec::new();
        }
        let key = format!(
            "{}\n{digest:016x}\n{}",
            query.trim().to_lowercase(),
            names.join("\n")
        );
        let cached = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, closest)| closest.clone());
        let closest = if let Some(closest) = cached {
            closest
        } else {
            let Some(closest) = self.meaning.closest(query, MEANING_HITS).await else {
                return Vec::new();
            };
            // An empty answer may come from a mirror that is not level
            // yet, so the next call asks again.
            if !closest.is_empty() {
                let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
                if cache.len() >= CACHED_QUERIES {
                    cache.clear();
                }
                cache.insert(key, (Instant::now(), closest.clone()));
            }
            closest
        };
        closest
            .iter()
            .filter_map(|name| names.iter().position(|known| known == name))
            .collect()
    }
}

/// The error of a discover call with `message`. Such a call changes nothing.
fn refuse(message: impl Into<String>) -> AgentError {
    littleguy_core::refusal::refused(message)
}

/// The text field `key` of `input`, when it is there.
fn text_field<'a>(input: &'a Value, key: &str) -> Result<Option<&'a str>, AgentError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(refuse(format!("`{key}` must be text"))),
    }
}

/// The input of a discover call: `discover_tools` or `discover_skills`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask<'a> {
    /// The words to find. Empty lists the whole catalog.
    pub query: &'a str,
    /// The most matches to return.
    pub limit: usize,
    /// The number of matches to skip.
    pub offset: usize,
}

impl<'a> Ask<'a> {
    /// The ask of `input`. A call with no query gets [`MAX_LIMIT`] by
    /// default, so it lists a catalog of that size whole.
    pub fn parse(input: &'a Value) -> Result<Self, AgentError> {
        let query = text_field(input, "query")?.unwrap_or_default();
        let limit = match input.get("limit") {
            None | Some(Value::Null) => kernel::default_limit(kernel::has_words(query)),
            Some(value) => littleguy_core::tool_args::whole_u64(value)
                .and_then(|limit| usize::try_from(limit).ok())
                .filter(|limit| (1..=MAX_LIMIT).contains(limit))
                .ok_or_else(|| refuse(format!("`limit` must be from 1 to {MAX_LIMIT}")))?,
        };
        let offset = match input.get("offset") {
            None | Some(Value::Null) => 0,
            Some(value) => littleguy_core::tool_args::whole_u64(value)
                .and_then(|offset| usize::try_from(offset).ok())
                .ok_or_else(|| refuse("`offset` must be a whole number, 0 or more"))?,
        };
        Ok(Self {
            query,
            limit,
            offset,
        })
    }

    /// The page of `total` matches that this ask lists.
    pub const fn page(&self, total: usize) -> (usize, usize) {
        kernel::page(total, self.offset, self.limit)
    }
}

/// The hint of a page that lists `start..end` of `total` matches, when a
/// match is left out. `tool` names the discover tool.
pub fn more_hint(tool: &str, start: usize, end: usize, total: usize) -> Option<String> {
    if end < total {
        Some(format!(
            "{} more. Call {tool} again with the same query and offset {end} to list them.",
            total - end
        ))
    } else if start == end && total > 0 {
        Some(format!(
            "The offset is past the last match. Give an offset below {total}."
        ))
    } else {
        None
    }
}

/// The JSON schema of a discover tool: `query`, `limit` and `offset`.
/// `what` names the items, such as "tools".
pub fn discover_schema(what: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {
                "type": "string",
                "description": format!(
                    "Words to find. Give no query to list all {what}."
                ),
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_LIMIT,
                "description": format!(
                    "The most {what} to return. The default is {MAX_LIMIT} with no \
                     query, and {DEFAULT_LIMIT} with a query."
                ),
            },
            "offset": {
                "type": "integer",
                "minimum": 0,
                "description": format!(
                    "The number of {what} to skip. To list the rest, give the offset \
                     that `next` names. The default is 0."
                ),
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A search that answers each query with `names` and counts its calls.
    #[derive(Debug)]
    struct Counted {
        names: Vec<&'static str>,
        calls: AtomicUsize,
    }

    impl Meaning for Counted {
        fn closest<'a>(
            &'a self,
            _query: &'a str,
            limit: usize,
        ) -> BoxFuture<'a, Option<Vec<String>>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(limit, MEANING_HITS);
            let names = self.names.iter().map(|name| (*name).to_owned()).collect();
            Box::pin(std::future::ready(Some(names)))
        }
    }

    fn counted(names: Vec<&'static str>) -> (Arc<Counted>, ByMeaning) {
        let search = Arc::new(Counted {
            names,
            calls: AtomicUsize::new(0),
        });
        (Arc::clone(&search), ByMeaning::new(search))
    }

    #[tokio::test]
    async fn the_order_maps_names_to_positions_and_drops_the_unknown() {
        let (_, by) = counted(vec!["b", "zz", "a"]);
        assert_eq!(by.order("find", &["a", "b", "c"], 0).await, vec![1, 0]);
    }

    #[tokio::test]
    async fn a_query_with_no_word_asks_nothing() {
        let (search, by) = counted(vec!["a"]);
        assert_eq!(by.order(" ,. ", &["a"], 0).await, Vec::<usize>::new());
        assert_eq!(search.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn the_cache_keys_the_query_words_and_the_names() {
        let (search, by) = counted(vec!["a", "b"]);
        by.order("Find it", &["a"], 7).await;
        by.order("  find it ", &["a"], 7).await;
        assert_eq!(search.calls.load(Ordering::SeqCst), 1, "the same query");
        // A new skill or tool asks again: the old answer may leave it out.
        assert_eq!(by.order("find it", &["a", "b"], 7).await, vec![0, 1]);
        assert_eq!(search.calls.load(Ordering::SeqCst), 2);
        // A changed description or body asks again too.
        by.order("find it", &["a", "b"], 8).await;
        assert_eq!(search.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn an_empty_answer_is_not_kept() {
        let (search, by) = counted(vec![]);
        by.order("find", &["a"], 0).await;
        by.order("find", &["a"], 0).await;
        assert_eq!(
            search.calls.load(Ordering::SeqCst),
            2,
            "a mirror that fills later gets asked again"
        );
    }

    #[tokio::test]
    async fn an_old_answer_asks_again() {
        let search = Arc::new(Counted {
            names: vec!["a"],
            calls: AtomicUsize::new(0),
        });
        let by = ByMeaning::new(Arc::clone(&search) as Arc<dyn Meaning>).with_ttl(Duration::ZERO);
        by.order("find", &["a"], 0).await;
        by.order("find", &["a"], 0).await;
        assert_eq!(search.calls.load(Ordering::SeqCst), 2);
        assert_eq!(CACHE_TTL, Duration::from_secs(60));
    }

    #[tokio::test]
    async fn a_full_cache_starts_again() {
        let (search, by) = counted(vec!["a"]);
        for n in 0..=CACHED_QUERIES {
            by.order(&format!("query {n}"), &["a"], 0).await;
        }
        let calls = CACHED_QUERIES + 1;
        assert_eq!(search.calls.load(Ordering::SeqCst), calls);
        assert!(by.cache.lock().unwrap().len() <= CACHED_QUERIES);
        // The last query stays in the new cache.
        by.order(&format!("query {CACHED_QUERIES}"), &["a"], 0)
            .await;
        assert_eq!(search.calls.load(Ordering::SeqCst), calls);
    }
}
