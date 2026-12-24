use super::*;

#[test]
fn no_store_reads_no_row() {
    let stores = SqliteStores::open_in_memory().unwrap();
    assert_eq!(stores.off_ledger_spend(&[], 0).unwrap(), []);
    assert_eq!(stores.off_ledger_slots(&[], 0, 100).unwrap(), []);
}

#[cfg(feature = "skills")]
mod skills {
    use super::*;
    use crate::skill_vets::{NewVet, SKILL, VetUsage};
    use crate::task_skills::{FROM_GATE, NewTaskSkill, WriteUsage};

    fn vet(model: &str, cost_usd_micros: Option<u64>, at_ms: i64) -> NewVet<'_> {
        NewVet {
            subject: SKILL,
            name: "deploy",
            draft: Some(1),
            digest: "d",
            verdict: "clear",
            ops: "[]",
            note: None,
            prompt: "vet-1",
            model,
            usage: Some(VetUsage {
                input_tokens: 3,
                output_tokens: 1,
                cost_usd_micros,
            }),
            at_ms,
        }
    }

    fn written(model: &str, cost_usd_micros: Option<u64>, at_ms: i64) -> NewTaskSkill<'_> {
        NewTaskSkill {
            key: "k",
            source: FROM_GATE,
            task_digest: "t",
            metaskill: "m",
            text: "1. Do.",
            model,
            usage: Some(WriteUsage {
                input_tokens: 5,
                output_tokens: 2,
                cost_usd_micros,
            }),
            at_ms,
        }
    }

    #[test]
    fn the_spend_keeps_the_order_of_the_stores_then_the_cost() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.add_vet(&vet("cheap", Some(1), 10)).unwrap();
        stores.add_vet(&vet("dear", Some(9), 10)).unwrap();
        stores
            .add_task_skill(&written("dear", Some(50), 10))
            .unwrap();
        let rows = stores
            .off_ledger_spend(&[TASK_SKILLS, SKILL_VETS], 0)
            .unwrap();
        let shown: Vec<_> = rows
            .iter()
            .map(|(label, row)| (*label, row.model.as_str(), row.cost_usd_micros))
            .collect();
        assert_eq!(
            shown,
            [
                ("task skills", "dear", 50),
                ("skill vet", "dear", 9),
                ("skill vet", "cheap", 1),
            ]
        );
    }

    #[test]
    fn the_slots_add_every_store() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.add_vet(&vet("m", Some(7), 110)).unwrap();
        stores.add_task_skill(&written("m", None, 120)).unwrap();
        stores.add_task_skill(&written("m", Some(3), 250)).unwrap();
        // A row before the window stays out.
        stores.add_vet(&vet("m", Some(100), 50)).unwrap();
        assert_eq!(
            stores.off_ledger_slots(ALL, 100, 100).unwrap(),
            [(100, 2, 7, 1), (200, 1, 3, 0)]
        );
    }
}
