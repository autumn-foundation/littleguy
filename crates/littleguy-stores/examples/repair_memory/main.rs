//! Offline repair of a split memory on a private copy.
//!
//! See docs/adr/repair-a-split-memory.md. This example never opens the input database.

mod evidence;
#[cfg(test)]
mod tests;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use autumn_harvest_agent::memory::MemoryBlock;
use autumn_plugin_aletheiadb::{AletheiaDb, AletheiaDbError, AletheiaTime, NodeView};
use clap::Parser;
use littleguy_stores::aletheia::fleet_template;
use serde_json::Value;

use evidence::{Fields, blocks, check_fact, entries, field, key, merge, original};

const FACT: &str = "Fact";
const SCOPE: &str = "MemoryScope";

/// Check one offline snapshot. No live database or network access is needed.
#[derive(Parser)]
struct Args {
    /// Private, quiescent snapshot of the memory directory of one agent.
    snapshot: PathBuf,
    /// Expected name of the active scope.
    #[arg(long)]
    scope: String,
    /// Id of the damaged `MemoryScope` in the resize diagnostic.
    #[arg(long)]
    damaged: Damaged,
    /// Configured vector dimensions.
    #[arg(long)]
    dimensions: u32,
    /// Configured temporal vector snapshot limit. Zero disables history.
    #[arg(long)]
    history: usize,
    /// Keep the verified copy in a fresh private folder beside the snapshot.
    #[arg(long)]
    keep: bool,
}

#[derive(Clone, Copy)]
struct Damaged(u64);

impl std::str::FromStr for Damaged {
    type Err = std::num::ParseIntError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse().map(Self)
    }
}

fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    for item in fs::read_dir(source)? {
        let item = item?;
        let ty = item.file_type()?;
        let to = target.join(item.file_name());
        if ty.is_dir() {
            fs::create_dir(&to)?;
            copy_tree(&item.path(), &to)?;
        } else {
            ensure!(ty.is_file(), "snapshot contains a link or special file");
            fs::copy(item.path(), to)?;
        }
    }
    Ok(())
}

async fn open(args: &Args, path: &Path) -> Result<AletheiaDb> {
    let mut config = fleet_template(args.dimensions, args.history);
    config.path = path.to_str().context("non-UTF-8 path")?.into();
    config.auto_vector_index = false;
    Ok(AletheiaDb::open(config).await?)
}

async fn nodes(db: &AletheiaDb, label: &'static str) -> Result<Vec<NodeView>> {
    let ids = db
        .with_engine("repair_scan", move |engine| {
            Ok::<_, AletheiaDbError>(
                engine
                    .scan_nodes_by_label(label)
                    .map(autumn_plugin_aletheiadb::aletheiadb::NodeId::as_u64)
                    .collect::<Vec<_>>(),
            )
        })
        .await?;
    Ok(db
        .read(move |tx| ids.into_iter().map(|id| tx.get_node(id)).collect())
        .await?)
}

struct Repair {
    active: NodeView,
    merged: Vec<MemoryBlock>,
    patches: Vec<(u64, Fields)>,
}

async fn plan(db: &AletheiaDb, args: &Args) -> Result<Repair> {
    let mut scopes = nodes(db, SCOPE).await?;
    ensure!(scopes.len() == 2, "expected exactly two scopes");
    let pos = scopes
        .iter()
        .position(|n| n.id == args.damaged.0)
        .context("missing damaged node")?;
    let bad = scopes.remove(pos);
    let active = scopes.remove(0);
    let broken = field(&bad.properties, "scope")?;
    let scope = args.scope.as_str();
    ensure!(
        !scope.is_empty() && broken != scope && field(&active.properties, "scope")? == scope,
        "wrong scope"
    );
    ensure!(
        blocks(&bad.properties).is_err(),
        "the second scope is readable"
    );
    let mut history = db.node_history(bad.id).await?;
    // A normal write records the malformed value as the latest version.
    // A changed property after a restart can leave only the original.
    if history
        .last()
        .is_some_and(|v| v.properties == bad.properties)
    {
        history.pop();
    }
    ensure!(
        history.len() == 1
            && history[0].label == SCOPE
            && field(&history[0].properties, "scope")? == scope,
        "ambiguous or unrelated scope history"
    );
    let old = blocks(&history[0].properties)?;
    let current = blocks(&active.properties)?;
    let mut recover = entries(&old)?;
    let mut keep = entries(&current)?;
    let recovered = recover
        .keys()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let merged = merge(old, current)?;
    let mut patches = Vec::new();
    for node in nodes(db, FACT).await? {
        let f = &node.properties;
        let name = field(f, "scope")?;
        ensure!(name == scope || name == broken, "unexpected fact scope");
        if f.get("live") == Some(&Value::Null) {
            ensure!(
                f.get("ended_ms").is_some_and(Value::is_number),
                "inconsistent ended fact"
            );
            if name == scope {
                ensure!(!recovered.contains(&key(f)?), "entry ended after the split");
            }
            continue;
        }
        if name == scope {
            check_fact(f, scope, &mut keep)?;
        } else {
            ensure!(
                f.get("ended_ms") == Some(&Value::Null) && field(f, "live").is_ok(),
                "ambiguous live fact"
            );
            let versions = db.node_history(node.id).await?;
            ensure!(
                versions.iter().all(|v| v.label == FACT),
                "fact label changed"
            );
            let mut prior = original(
                f,
                versions.into_iter().map(|v| v.properties).collect(),
                scope,
            )?;
            check_fact(&prior, scope, &mut recover)?;
            prior.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "scope" | "block" | "text" | "live" | "labels" | "key" | "run"
                )
            });
            patches.push((node.id, prior));
        }
    }
    ensure!(
        recover.is_empty() && keep.is_empty(),
        "a block entry has no matching fact"
    );
    Ok(Repair {
        active,
        merged,
        patches,
    })
}

async fn run(args: &Args) -> Result<Option<PathBuf>> {
    ensure!(
        args.snapshot.symlink_metadata()?.is_dir(),
        "expected a snapshot directory"
    );
    let source = args.snapshot.canonicalize()?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let stage = builder
        .prefix("repair-")
        .tempdir_in(source.parent().context("missing parent")?)?;
    let path = stage.path().join("memory");
    fs::create_dir(&path)?;
    copy_tree(&source, &path)?;
    let db = open(args, &path).await?;
    let Repair {
        active,
        merged,
        patches,
    } = plan(&db, args).await?;
    let count = patches.len();
    let id = active.id;
    let damaged = args.damaged.0;
    let update = Fields::from_iter([(
        "blocks".into(),
        Value::String(serde_json::to_string(&merged)?),
    )]);
    db.write(move |tx| {
        for (fact, fields) in patches {
            tx.update_node(fact, &fields)?;
        }
        tx.update_node(id, &update)?;
        tx.retract_node(damaged, AletheiaTime::now()?)
    })
    .await?;
    drop(db);
    let db = open(args, &path).await?;
    let scopes = nodes(&db, SCOPE).await?;
    ensure!(
        scopes.len() == 1
            && scopes[0].id == id
            && field(&scopes[0].properties, "scope")? == args.scope
            && blocks(&scopes[0].properties)? == merged,
        "scope failed verification after reopen"
    );
    let mut expected = entries(&merged)?;
    for node in nodes(&db, FACT).await? {
        if node.properties.get("live") != Some(&Value::Null) {
            check_fact(&node.properties, &args.scope, &mut expected)?;
        }
    }
    ensure!(expected.is_empty(), "missing fact after reopen");
    drop(db);
    println!("Verified {count} recovered entries after reopen.");
    Ok(args.keep.then(|| stage.keep().join("memory")))
}

#[tokio::main]
async fn main() -> Result<()> {
    if let Some(path) = run(&Args::parse()).await? {
        println!("Repaired copy at {}", path.display());
    }
    Ok(())
}
