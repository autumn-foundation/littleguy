//! The files of the warehouse, and the queries over them.
//!
//! Each assistant has one Parquet file. A build replaces it whole, through
//! a rename, so a query reads the old file or the new one. `DuckDB` runs in
//! memory for each call and keeps no database of its own.
//!
//! A query reads only the files of the assistants that it names, and it
//! drops each evicted digest before it counts anything. So an evicted fact
//! never changes a count either.

use std::path::{Path, PathBuf};

use duckdb::{Connection, params, params_from_iter};
use littleguy_stores::backup_facts::BackupFact;
use serde::{Deserialize, Serialize};

use crate::fact::{Digest, Row, terms};

/// The most groups of one page of an answer.
pub const MAX_LIMIT: u32 = 200;

/// The groups of a page when the query names no limit.
const DEFAULT_LIMIT: u32 = 50;

/// The memory that `DuckDB` may take. The rows are short, and a build needs
/// the rest of the Sprite for the restored backup.
const MEMORY_LIMIT: &str = "512MB";

/// The key of one assistant: its name and when zerg added it. A new
/// assistant with an old name has another key, so it never shows the facts
/// of the old one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AgentKey(String);

/// A text that is no agent key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("an agent key is 1 to 100 of a-z, A-Z, 0-9, `-` and `_`")]
pub struct BadAgentKey;

impl AgentKey {
    /// The text of the key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for AgentKey {
    type Error = BadAgentKey;

    fn try_from(text: String) -> Result<Self, BadAgentKey> {
        let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
        if (1..=100).contains(&text.len()) && text.bytes().all(plain) {
            Ok(Self(text))
        } else {
            Err(BadAgentKey)
        }
    }
}

impl From<AgentKey> for String {
    fn from(key: AgentKey) -> Self {
        key.0
    }
}

/// What a query looks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// The facts that two assistants or more hold.
    Shared,
    /// The topics on which two assistants hold different facts. They are
    /// leads: "likes tea" and "likes coffee" can both be true.
    Differs,
    /// The facts that hold most words of a text. An empty text gives every
    /// fact, newest first.
    Search(String),
    /// The facts with these digests.
    Facts(Vec<Digest>),
}

/// One query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    /// The assistants that the query may read. It reads no other.
    pub agents: Vec<AgentKey>,
    /// The facts that the owner evicted. They are required, so a caller
    /// that forgets them gets an error and not the evicted facts.
    pub evicted: Vec<Digest>,
    /// What the query looks for.
    pub view: View,
    /// The most groups, up to [`MAX_LIMIT`].
    #[serde(default)]
    pub limit: Option<u32>,
    /// The groups to skip.
    #[serde(default)]
    pub offset: u32,
}

/// One assistant that holds a fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    /// The assistant.
    pub agent: AgentKey,
    /// The memory block that holds it.
    pub block: String,
    /// The whole entry, as the assistant holds it.
    pub text: String,
    /// When the assistant wrote it, in epoch milliseconds.
    pub added_ms: Option<i64>,
}

/// One fact, with each assistant that holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    /// Its digest.
    pub digest: Digest,
    /// What it states, in the words of its newest holder.
    pub text: String,
    /// Its holders, newest first.
    pub holders: Vec<Holder>,
}

/// One fact, or the facts of one topic in the view [`View::Differs`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// The subject of a keyed fact.
    pub subject: Option<String>,
    /// The relation of a keyed fact.
    pub relation: Option<String>,
    /// The facts.
    pub facts: Vec<Fact>,
}

/// One page of an answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    /// The groups of this page.
    pub groups: Vec<Group>,
    /// How many groups the whole answer has.
    pub total: u64,
}

/// Why the warehouse failed.
#[derive(Debug, thiserror::Error)]
pub enum WarehouseError {
    /// `DuckDB` failed.
    #[error("the warehouse did not answer: {0}")]
    Duck(duckdb::Error),
    /// A file did not read or write.
    #[error("a file of the warehouse did not write: {0}")]
    Io(std::io::Error),
    /// A row holds a bad value.
    #[error("a row of the warehouse is bad: {0}")]
    Row(String),
}

impl From<std::io::Error> for WarehouseError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<duckdb::Error> for WarehouseError {
    fn from(error: duckdb::Error) -> Self {
        Self::Duck(error)
    }
}

/// What one write kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    /// The facts in the file.
    pub facts: u64,
    /// The entries that the outside tag kept out.
    pub left_out: u64,
}

/// The Parquet files under one directory.
#[derive(Debug, Clone)]
pub struct Warehouse {
    dir: PathBuf,
}

/// `text` as a SQL string literal.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// `items` as a SQL list of string literals.
fn literals<'a>(items: impl Iterator<Item = &'a str>) -> String {
    items.map(literal).collect::<Vec<_>>().join(", ")
}

/// A `DuckDB` in memory that loads nothing from the network.
fn connect() -> Result<Connection, duckdb::Error> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(&format!(
        "SET autoinstall_known_extensions = false;
         SET autoload_known_extensions = false;
         SET memory_limit = '{MEMORY_LIMIT}';
         SET threads = 2;"
    ))?;
    Ok(conn)
}

impl Warehouse {
    /// The warehouse in `dir`, which exists after this call.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory does not make.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, WarehouseError> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    fn file(&self, agent: &AgentKey) -> PathBuf {
        self.dir.join(format!("{}.parquet", agent.as_str()))
    }

    fn staged(&self, agent: &AgentKey) -> PathBuf {
        self.dir.join(format!("{}.next", agent.as_str()))
    }

    /// Whether the warehouse holds a file of `agent`.
    #[must_use]
    pub fn holds(&self, agent: &AgentKey) -> bool {
        self.file(agent).is_file()
    }

    /// Replaces the facts of `agent` with `facts`.
    ///
    /// # Errors
    ///
    /// Returns an error when `DuckDB` or the disk fails. The old file then
    /// stays.
    pub fn write(&self, agent: &AgentKey, facts: &[BackupFact]) -> Result<Written, WarehouseError> {
        let written = self.stage(agent, facts)?;
        self.publish(agent)?;
        Ok(written)
    }

    /// Writes `facts` to a file beside the facts of `agent`. No query reads
    /// it before [`Self::publish`].
    ///
    /// # Errors
    ///
    /// Returns an error when `DuckDB` or the disk fails.
    pub fn stage(&self, agent: &AgentKey, facts: &[BackupFact]) -> Result<Written, WarehouseError> {
        let conn = connect()?;
        conn.execute_batch(
            "CREATE TABLE facts (agent VARCHAR, block VARCHAR, text VARCHAR, body VARCHAR,
                folded VARCHAR, digest VARCHAR, topic VARCHAR, subject VARCHAR,
                relation VARCHAR, added_ms BIGINT)",
        )?;
        let mut written = Written {
            facts: 0,
            left_out: 0,
        };
        {
            let mut rows = conn.appender("facts")?;
            for fact in facts {
                let Some(row) = Row::read(&fact.text) else {
                    written.left_out += 1;
                    continue;
                };
                rows.append_row(params![
                    agent.as_str(),
                    fact.block,
                    fact.text,
                    row.body,
                    row.folded,
                    row.digest.as_str(),
                    row.topic.as_ref().map(Digest::as_str),
                    row.subject,
                    row.relation,
                    fact.added_ms,
                ])?;
                written.facts += 1;
            }
            rows.flush()?;
        }
        let next = self.staged(agent);
        conn.execute_batch(&format!(
            "COPY facts TO {} (FORMAT parquet, COMPRESSION zstd)",
            literal(&next.to_string_lossy())
        ))?;
        std::fs::File::open(&next)?.sync_all()?;
        Ok(written)
    }

    /// Replaces the facts of `agent` with the staged ones.
    ///
    /// # Errors
    ///
    /// Returns an error when the disk fails. The old file then stays.
    pub fn publish(&self, agent: &AgentKey) -> Result<(), WarehouseError> {
        std::fs::rename(self.staged(agent), self.file(agent))?;
        Ok(())
    }

    /// Deletes the file of each assistant that is not in `keep`.
    ///
    /// # Errors
    ///
    /// Returns an error when the disk fails.
    pub fn keep_only(&self, keep: &[AgentKey]) -> Result<(), WarehouseError> {
        for entry in std::fs::read_dir(&self.dir)? {
            let path = entry?.path();
            if !keep.iter().any(|agent| self.file(agent) == path) {
                std::fs::remove_file(&path)?;
            }
        }
        Ok(())
    }

    /// Answers `query`.
    ///
    /// # Errors
    ///
    /// Returns an error when `DuckDB` fails or a row is bad.
    pub fn query(&self, query: &Query) -> Result<Page, WarehouseError> {
        self.load(query)?
            .map_or_else(|| Ok(Page::default()), |conn| page(&conn, query))
    }

    /// The rows that `query` may read, in memory, or `None` when there is no
    /// file. A build can replace a file at any time, so one answer reads
    /// each file once.
    fn load(&self, query: &Query) -> Result<Option<Connection>, WarehouseError> {
        let files: Vec<PathBuf> = query
            .agents
            .iter()
            .map(|agent| self.file(agent))
            .filter(|path| path.is_file())
            .collect();
        if files.is_empty() {
            return Ok(None);
        }
        let conn = connect()?;
        let evicted = literals(query.evicted.iter().map(Digest::as_str));
        let filter = if evicted.is_empty() {
            String::new()
        } else {
            format!("WHERE digest NOT IN ({evicted})")
        };
        conn.execute_batch(&format!(
            "CREATE TEMP TABLE rows AS SELECT * FROM read_parquet([{}]) {filter}",
            literals(
                files
                    .iter()
                    .map(|path| path.to_string_lossy())
                    .collect::<Vec<_>>()
                    .iter()
                    .map(AsRef::as_ref)
            )
        ))?;
        Ok(Some(conn))
    }
}

/// The page of `query` from the loaded rows of `conn`.
fn page(conn: &Connection, query: &Query) -> Result<Page, WarehouseError> {
    let (column, ids, total) = page_ids(conn, query)?;
    let groups = read_groups(conn, column, &ids)?;
    Ok(Page { groups, total })
}

/// The ids of the groups of one page of `query`, in order, with the column
/// that holds them and the count of all groups.
fn page_ids(
    conn: &Connection,
    query: &Query,
) -> Result<(&'static str, Vec<String>, u64), WarehouseError> {
    let mut words = Vec::new();
    let (column, sql) = match &query.view {
        View::Shared => (
            "digest",
            String::from(
                "SELECT digest AS id FROM rows GROUP BY digest HAVING count(DISTINCT agent) > 1
                 ORDER BY count(DISTINCT agent) DESC, max(added_ms) DESC NULLS LAST, id",
            ),
        ),
        // Two assistants that hold the same list of facts agree. So a topic
        // differs only when an assistant lacks one of its facts.
        View::Differs => (
            "topic",
            String::from(
                "SELECT topic AS id FROM rows WHERE topic IS NOT NULL GROUP BY topic
                 HAVING count(DISTINCT agent) > 1 AND count(DISTINCT digest) > 1
                    AND count(DISTINCT agent || ' ' || digest)
                        < count(DISTINCT agent) * count(DISTINCT digest)
                 ORDER BY max(added_ms) DESC NULLS LAST, id",
            ),
        ),
        View::Search(text) => {
            words = terms(text);
            let score = if words.is_empty() {
                String::from("0")
            } else {
                vec!["contains(folded, ?)::INTEGER"; words.len()].join(" + ")
            };
            (
                "digest",
                format!(
                    "SELECT digest AS id FROM (SELECT *, {score} AS score FROM rows)
                     GROUP BY digest HAVING max(score) * 2 >= {}
                     ORDER BY max(score) DESC, count(DISTINCT agent) DESC,
                        max(added_ms) DESC NULLS LAST, id",
                    words.len()
                ),
            )
        }
        View::Facts(digests) => (
            "digest",
            format!(
                "SELECT DISTINCT digest AS id FROM rows WHERE digest IN ({}) ORDER BY id",
                if digests.is_empty() {
                    String::from("''")
                } else {
                    literals(digests.iter().map(Digest::as_str))
                }
            ),
        ),
    };
    let total: u64 = conn.query_row(
        &format!("SELECT count(*) FROM ({sql})"),
        params_from_iter(words.iter()),
        |row| row.get(0),
    )?;
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let mut statement = conn.prepare(&format!("{sql} LIMIT {limit} OFFSET {}", query.offset))?;
    let ids = statement
        .query_map(params_from_iter(words.iter()), |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok((column, ids, total))
}

/// The groups `ids` of `column`, in that order.
fn read_groups(
    conn: &Connection,
    column: &str,
    ids: &[String],
) -> Result<Vec<Group>, WarehouseError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut groups: Vec<Group> = ids
        .iter()
        .map(|_| Group {
            subject: None,
            relation: None,
            facts: Vec::new(),
        })
        .collect();
    let mut statement = conn.prepare(&format!(
        "SELECT {column}, digest, body, subject, relation, agent, block, text, added_ms
         FROM rows WHERE {column} IN ({})
         ORDER BY added_ms DESC NULLS LAST, agent, block, text",
        literals(ids.iter().map(String::as_str))
    ))?;
    let mut rows = statement.query([])?;
    let bad = |error: &dyn std::fmt::Display| WarehouseError::Row(error.to_string());
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let Some(group) = ids
            .iter()
            .position(|each| *each == id)
            .and_then(|at| groups.get_mut(at))
        else {
            continue;
        };
        let digest = Digest::try_from(row.get::<_, String>(1)?).map_err(|error| bad(&error))?;
        let holder = Holder {
            agent: AgentKey::try_from(row.get::<_, String>(5)?).map_err(|error| bad(&error))?,
            block: row.get(6)?,
            text: row.get(7)?,
            added_ms: row.get(8)?,
        };
        if group.facts.is_empty() {
            group.subject = row.get(3)?;
            group.relation = row.get(4)?;
        }
        match group.facts.iter_mut().find(|fact| fact.digest == digest) {
            Some(fact) => fact.holders.push(holder),
            None => group.facts.push(Fact {
                digest,
                text: row.get(2)?,
                holders: vec![holder],
            }),
        }
    }
    Ok(groups)
}

/// Deletes the files that a stopped build left in `dir`.
///
/// # Errors
///
/// Returns an error when the disk fails.
pub fn empty(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
mod tests;
