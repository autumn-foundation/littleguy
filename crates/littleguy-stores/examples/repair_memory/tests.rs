//! The repair refuses to trade a newer edit or a flow label for an old entry.

use super::*;
use serde_json::json;

fn block(entry: &str) -> MemoryBlock {
    let mut block = MemoryBlock::new("memory", "current", 8);
    block.entries.push(entry.into());
    block
        .labels
        .insert(entry.into(), ["outside".to_owned()].into());
    block.writers.insert(entry.into(), format!("op-{entry}"));
    block
}

#[test]
fn keeps_both_writers_and_labels_at_exact_capacity() -> Result<()> {
    let merged = merge(vec![block("past")], vec![block("here")])?;
    assert_eq!(merged[0].entries, ["past", "here"]);
    assert_eq!(merged[0].writers["here"], "op-here");
    assert_eq!(merged[0].writers["past"], "op-past");
    assert_eq!(merged[0].labels["past"], ["outside".to_owned()].into());
    Ok(())
}

#[test]
fn refuses_overlap_overflow_and_orphan_labels() {
    assert!(merge(vec![block("old")], vec![block("old")]).is_err());
    assert!(merge(vec![block("older")], vec![block("here")]).is_err());
    let mut broken = block("old");
    broken.entries.clear();
    assert!(merge(vec![broken], vec![block("new")]).is_err());
}

fn fact(entry: &str) -> Fields {
    serde_json::from_value(json!({
        "kind":"Fact", "scope":"agent", "text":entry, "block":"memory",
        "live":format!("agent\u{1f}memory\u{1f}{entry}"), "added_ms":42,
        "labels":"[\"outside\"]", "ended_ms":null
    }))
    .unwrap()
}

#[test]
fn refuses_ambiguous_missing_and_ended_history() {
    let valid = fact("old");
    let mut bad = valid.clone();
    bad.insert("text".into(), json!("swapped"));
    assert!(original(&bad, vec![valid.clone()], "agent").is_ok());
    assert!(original(&bad, vec![valid.clone(), fact("new")], "agent").is_err());
    assert!(original(&bad, vec![bad.clone()], "agent").is_err());
    let mut ended = valid.clone();
    ended.insert("live".into(), Value::Null);
    assert!(original(&bad, vec![valid, ended], "agent").is_err());
}

fn scope_fields(entry: &str) -> Fields {
    serde_json::from_value(json!({"kind":SCOPE,"scope":"agent","next_key":4,
        "blocks":serde_json::to_string(&vec![block(entry)]).unwrap()}))
    .unwrap()
}

#[tokio::test]
async fn repairs_only_a_copy_and_reopens_it() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut args = Args {
        snapshot: root.path().join("source"),
        scope: "agent".into(),
        damaged: Damaged(0),
        dimensions: 4,
        history: 0,
        keep: false,
    };
    let db = open(&args, &args.snapshot).await?;
    let scope_id = db.create_node(SCOPE, &scope_fields("past")).await?;
    let id = db.create_node(FACT, &fact("past")).await?;
    let mut corrupt = Fields::from_iter([("scope".into(), json!("wrong"))]);
    corrupt.insert("blocks".into(), json!("invalid"));
    db.update_node(scope_id, &corrupt).await?;
    corrupt.remove("blocks");
    corrupt.insert("text".into(), json!("wrong"));
    corrupt.insert("labels".into(), json!("invalid"));
    db.update_node(id, &corrupt).await?;
    let active = db.create_node(SCOPE, &scope_fields("here")).await?;
    db.create_node(FACT, &fact("here")).await?;
    drop(db);
    args.damaged = Damaged(scope_id);
    assert!(run(&args).await?.is_none());
    args.keep = true;
    let output = run(&args).await?.unwrap();
    let repaired = open(&args, &output).await?;
    assert_eq!(repaired.get_node(id).await?.properties, fact("past"));
    let current = repaired.get_node(active).await?;
    assert_eq!(current.properties["next_key"], 4);
    assert_eq!(blocks(&current.properties)?[0].entries, ["past", "here"]);
    drop(repaired);
    let untouched = open(&args, &args.snapshot).await?;
    assert_eq!(untouched.get_node(id).await?.properties["text"], "wrong");
    drop(untouched);
    args.snapshot = output;
    assert!(run(&args).await.is_err());
    Ok(())
}

#[test]
fn a_missing_or_changed_label_stops_the_repair() -> Result<()> {
    let mut bad = fact("past");
    let mut expected = entries(&[block("past")])?;
    bad.remove("labels");
    assert!(check_fact(&bad, "agent", &mut expected).is_err());
    bad.insert("labels".into(), json!("[]"));
    assert!(check_fact(&bad, "agent", &mut expected).is_err());
    Ok(())
}

#[test]
fn restores_a_large_labelled_set_without_removing_newer_entries() -> Result<()> {
    for (past, present, labelled) in [(50, 5, 50), (11, 70, 3)] {
        let mut older = MemoryBlock::new("memory", "old", 1024);
        let mut newer = MemoryBlock::new("memory", "new", 1024);
        for i in 0..past {
            let text = format!("past {i}");
            if i < labelled {
                older
                    .labels
                    .insert(text.clone(), ["outside".to_owned()].into());
            }
            older.entries.push(text);
        }
        for i in 0..present {
            newer.entries.push(format!("new {i}"));
        }
        let mut combined = older.entries.clone();
        combined.extend(newer.entries.iter().cloned());
        let output = merge(vec![older.clone()], vec![newer])?;
        assert_eq!(output[0].entries, combined);
        assert_eq!(output[0].labels, older.labels);
        assert_eq!(output[0].description, "new");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_a_link_out_of_the_snapshot() -> Result<()> {
    let source = tempfile::tempdir()?;
    let target = tempfile::tempdir()?;
    std::os::unix::fs::symlink(target.path(), source.path().join("escape"))?;
    assert!(copy_tree(source.path(), target.path()).is_err());
    Ok(())
}
