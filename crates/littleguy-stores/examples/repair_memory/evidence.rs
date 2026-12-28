//! A recovery needs independent agreement between the block and fact histories.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context as _, Result, ensure};
use autumn_harvest_agent::memory::MemoryBlock;
use serde_json::{Map, Value};

/// A node property map.
pub type Fields = Map<String, Value>;
type Labels = BTreeSet<String>;
/// The distinct entries and their flow labels.
pub type Entries = BTreeMap<(String, String), Labels>;

/// Read a required field without including its contents in an error.
pub fn field<'a>(fields: &'a Fields, name: &str) -> Result<&'a str> {
    fields
        .get(name)
        .and_then(Value::as_str)
        .context("missing string property")
}

/// Decode a scope without exposing its text in an error.
pub fn blocks(fields: &Fields) -> Result<Vec<MemoryBlock>> {
    serde_json::from_str(field(fields, "blocks")?)
        .map_err(|_| anyhow::anyhow!("invalid block list"))
}

/// Reject duplicate entries and metadata without an entry.
pub fn entries(blocks: &[MemoryBlock]) -> Result<Entries> {
    let mut seen = BTreeSet::new();
    let mut result = Entries::new();
    for b in blocks {
        ensure!(seen.insert(&b.label), "duplicate block");
        ensure!(
            b.labels
                .keys()
                .chain(b.writers.keys())
                .all(|k| b.entries.contains(k)),
            "orphan entry metadata"
        );
        for text in &b.entries {
            let labels = b.labels.get(text).cloned().unwrap_or_default();
            ensure!(
                result
                    .insert((b.label.clone(), text.clone()), labels)
                    .is_none(),
                "duplicate entry"
            );
        }
    }
    Ok(result)
}

/// Prepend older entries to current blocks within the current limits.
pub fn merge(old: Vec<MemoryBlock>, mut current: Vec<MemoryBlock>) -> Result<Vec<MemoryBlock>> {
    let before = entries(&old)?;
    let now = entries(&current)?;
    ensure!(
        !before.is_empty() && before.keys().all(|key| !now.contains_key(key)),
        "empty or overlapping recovery"
    );
    for mut b in old {
        let to = current
            .iter_mut()
            .find(|a| a.label == b.label)
            .context("block no longer configured")?;
        b.entries.append(&mut to.entries);
        to.entries = b.entries;
        to.labels.extend(b.labels);
        to.writers.extend(b.writers);
        ensure!(
            to.used_chars() <= to.limit_chars,
            "merged entries exceed the current limit"
        );
    }
    Ok(current)
}

/// Identify an entry within a scope.
pub fn key(f: &Fields) -> Result<(String, String)> {
    Ok((field(f, "block")?.into(), field(f, "text")?.into()))
}

/// Consume exactly one match, including the labels.
pub fn check_fact(f: &Fields, scope: &str, remaining: &mut Entries) -> Result<()> {
    let (block, text) = key(f)?;
    let live = format!("{scope}\u{1f}{block}\u{1f}{text}");
    ensure!(
        field(f, "kind")? == "Fact"
            && field(f, "scope")? == scope
            && field(f, "live")? == live
            && f.get("ended_ms") == Some(&Value::Null),
        "inconsistent live fact"
    );
    let labels: Labels = serde_json::from_str(field(f, "labels")?)
        .map_err(|_| anyhow::anyhow!("invalid flow labels"))?;
    ensure!(
        remaining.remove(&(block, text)) == Some(labels),
        "fact and block disagree or labels differ"
    );
    Ok(())
}

/// Select the sole prior fact under the intended name.
pub fn original(current: &Fields, history: Vec<Fields>, scope: &str) -> Result<Fields> {
    let added = current
        .get("added_ms")
        .and_then(Value::as_i64)
        .context("missing creation time")?;
    let mut candidate = None;
    for version in history {
        ensure!(
            version.get("ended_ms") == Some(&Value::Null) && field(&version, "live").is_ok(),
            "fact ended"
        );
        ensure!(
            version.get("added_ms").and_then(Value::as_i64) == Some(added),
            "creation time changed"
        );
        if field(&version, "scope")? == scope {
            ensure!(
                field(&version, "live")?
                    == format!(
                        "{scope}\u{1f}{}\u{1f}{}",
                        field(&version, "block")?,
                        field(&version, "text")?
                    ),
                "invalid historical key"
            );
            ensure!(candidate.is_none(), "ambiguous fact history");
            candidate = Some(version);
        } else {
            ensure!(
                field(&version, "scope")? == field(current, "scope")?,
                "foreign history"
            );
        }
    }
    candidate.context("no matching history")
}
