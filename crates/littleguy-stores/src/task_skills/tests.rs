use super::*;

fn skill(at_ms: i64, cost: Option<u64>) -> NewTaskSkill<'static> {
    NewTaskSkill {
        key: "k",
        source: FROM_GATE,
        task_digest: "t1",
        metaskill: "m1",
        text: "1. Read.\n2. Sort.",
        model: "vendor/model",
        usage: Some(WriteUsage {
            input_tokens: 100,
            output_tokens: 20,
            cost_usd_micros: cost,
        }),
        at_ms,
    }
}

#[test]
fn an_op_settles_only_its_own_rows() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.last_task_skill().unwrap(), 0);
    let first = stores.add_task_skill(&skill(1, Some(5))).unwrap();
    assert_eq!(stores.settle_task_skills(0, &ANY, "answered").unwrap(), 1);
    let before = stores.last_task_skill().unwrap();
    assert_eq!(before, first);
    stores
        .add_task_skill(&NewTaskSkill {
            source: FROM_TOOL,
            ..skill(2, None)
        })
        .unwrap();
    assert_eq!(
        stores.settle_task_skills(before, &ANY, "failed").unwrap(),
        1
    );
    // A settled row keeps its outcome.
    assert_eq!(stores.settle_task_skills(0, &ANY, "late").unwrap(), 0);
    let rows = stores.task_skills(10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0].source.as_str(), rows[0].outcome.as_deref()),
        (FROM_TOOL, Some("failed"))
    );
    assert_eq!(rows[1].outcome.as_deref(), Some("answered"));
    assert_eq!(rows[1].metaskill, "m1");
    assert_eq!(rows[1].cost_usd_micros, Some(5));
}

/// The keys of an op whose run is not known.
const ANY: OpKeys<'static> = OpKeys {
    gate: "gate:m1",
    run: None,
};

#[test]
fn an_op_with_a_known_run_leaves_the_rows_of_a_tick() {
    let stores = SqliteStores::open_in_memory().unwrap();
    let row = |key: &'static str| NewTaskSkill {
        key,
        ..skill(1, None)
    };
    stores.add_task_skill(&row("inc:s3:0:c1")).unwrap();
    stores.add_task_skill(&row("gate:m1")).unwrap();
    stores.add_task_skill(&row("inc:s4:0:c1")).unwrap();
    stores.add_task_skill(&row("inc:s40:0:c1")).unwrap();
    let op = OpKeys {
        gate: "gate:m1",
        run: Some("inc:s4"),
    };
    assert_eq!(stores.settle_task_skills(0, &op, "answered").unwrap(), 2);
    let settled: Vec<(String, Option<String>)> = stores
        .task_skills(10)
        .unwrap()
        .into_iter()
        .map(|row| (row.text.clone(), row.outcome))
        .collect();
    let outcomes: Vec<Option<&str>> = settled.iter().map(|(_, o)| o.as_deref()).collect();
    // Newest first: s40 and s3 belong to ticks, so they keep no outcome.
    assert_eq!(outcomes, [None, Some("answered"), Some("answered"), None]);
}

#[test]
fn a_retry_reads_the_kept_skill_by_its_key() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.task_skill_by_key("k").unwrap(), None);
    stores.add_task_skill(&skill(1, None)).unwrap();
    assert_eq!(
        stores.task_skill_by_key("k").unwrap().as_deref(),
        Some("1. Read.\n2. Sort.")
    );
    assert_eq!(stores.task_skill_by_key("other").unwrap(), None);
}

#[test]
fn the_spend_counts_each_call_and_the_unpriced_ones() {
    let stores = SqliteStores::open_in_memory().unwrap();
    stores.add_task_skill(&skill(10, Some(7))).unwrap();
    stores.add_task_skill(&skill(20, None)).unwrap();
    stores.add_task_skill(&skill(5, Some(100))).unwrap();
    let spend = stores
        .off_ledger_spend(&[crate::off_ledger::TASK_SKILLS], 10)
        .unwrap();
    assert_eq!(spend.len(), 1);
    assert_eq!(
        (
            spend[0].1.calls,
            spend[0].1.input_tokens,
            spend[0].1.cost_usd_micros,
            spend[0].1.unpriced
        ),
        (2, 200, 7, 1)
    );
}

#[test]
fn the_log_keeps_the_newest_rows() {
    let stores = SqliteStores::open_in_memory().unwrap();
    for at in 0..(MAX_TASK_SKILLS + 3) {
        stores.add_task_skill(&skill(at, None)).unwrap();
    }
    let rows = stores
        .task_skills(u32::try_from(MAX_TASK_SKILLS).unwrap() + 10)
        .unwrap();
    assert_eq!(i64::try_from(rows.len()).unwrap(), MAX_TASK_SKILLS);
    assert_eq!(rows.last().unwrap().at_ms, 3);
}
