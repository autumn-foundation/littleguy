//! Each Verus proof mirrors a Rust function. This guard fails when a
//! mirrored body drifts from its source, so a proof never covers stale code.
//!
//! A file marks each mirrored body with `// mirror-begin <name>` and
//! `// mirror-end <name>`. A file with one body may leave out the name.

use std::error::Error;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

/// Each mirrored body of the file at `path`, in order, with white space
/// removed.
fn mirrored_bodies(path: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let text = std::fs::read_to_string(path)?;
    let mut bodies = Vec::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("// mirror-begin") {
        let after = &rest[start..];
        let end = after
            .find("// mirror-end")
            .ok_or("a mirror-begin has no mirror-end")?;
        let body: String = after[..end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        bodies.push(body);
        rest = &after[end + "// mirror-end".len()..];
    }
    if bodies.is_empty() {
        return Err(format!("{} has no mirror markers", path.display()).into());
    }
    Ok(bodies)
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Fails unless `source` and `proof` mirror the same bodies.
fn mirrors(source: &str, proof: &str) -> TestResult {
    let source_bodies = mirrored_bodies(&root().join(source))?;
    let proof_bodies = mirrored_bodies(&root().join(proof))?;
    assert_eq!(
        source_bodies, proof_bodies,
        "update {proof} with the new bodies of {source}"
    );
    Ok(())
}

#[test]
fn the_routing_proof_covers_the_shipped_decide() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/route.rs",
        "formal/verus/src/route.rs",
    )
}

#[test]
fn the_pairing_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/pairing.rs",
        "formal/verus/src/pairing.rs",
    )
}

#[test]
fn the_call_answer_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/call_answer.rs",
        "formal/verus/src/call_answer.rs",
    )
}

#[test]
fn the_acp_load_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-acp/src/load.rs",
        "formal/verus/src/acp_load.rs",
    )
}

#[test]
fn the_address_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/addr.rs",
        "formal/verus/src/addr.rs",
    )
}

#[test]
fn the_house_key_proof_covers_the_shipped_kernels() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/house_keys.rs",
        "formal/verus/src/house_keys.rs",
    )
}

#[test]
fn the_patch_path_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/patch_path.rs",
        "formal/verus/src/patch_path.rs",
    )
}

#[test]
fn the_compaction_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/compaction.rs",
        "formal/verus/src/compaction.rs",
    )
}

#[test]
fn the_scope_rebuild_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/scope_rebuild.rs",
        "formal/verus/src/scope_rebuild.rs",
    )
}

#[test]
fn the_script_name_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/script_name.rs",
        "formal/verus/src/script_name.rs",
    )
}

#[test]
fn the_tenant_name_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/tenant_name.rs",
        "formal/verus/src/tenant_name.rs",
    )
}

#[test]
fn the_note_name_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/note_name.rs",
        "formal/verus/src/note_name.rs",
    )
}

#[test]
fn the_argv_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/argv.rs",
        "formal/verus/src/argv.rs",
    )
}

#[test]
fn the_code_text_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/code_text.rs",
        "formal/verus/src/code_text.rs",
    )
}

#[test]
fn the_unread_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/unread.rs",
        "formal/verus/src/unread.rs",
    )
}

#[test]
fn the_colleague_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/colleague.rs",
        "formal/verus/src/colleague.rs",
    )
}

#[test]
fn the_reembed_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/reembed.rs",
        "formal/verus/src/reembed.rs",
    )
}

#[test]
fn the_ref_clash_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/ref_clash.rs",
        "formal/verus/src/ref_clash.rs",
    )
}

#[test]
fn the_plan_spend_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/op_plan.rs",
        "formal/verus/src/op_plan.rs",
    )
}

#[test]
fn the_plan_spend_proof_has_the_shipped_hint_room() -> TestResult {
    let proof = std::fs::read_to_string(root().join("formal/verus/src/op_plan.rs"))?;
    let line = format!(
        "pub const SAVE_HINT_ROOM: u64 = {};",
        littleguy_core::op_plan::SAVE_HINT_ROOM
    );
    assert!(proof.contains(&line), "update SAVE_HINT_ROOM in the proof");
    Ok(())
}

#[test]
fn the_quiet_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/quiet.rs",
        "formal/verus/src/quiet.rs",
    )
}

#[test]
fn the_permissions_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/permissions.rs",
        "formal/verus/src/permissions.rs",
    )
}

#[test]
fn the_tick_calls_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/tick_calls.rs",
        "formal/verus/src/tick_calls.rs",
    )
}

#[test]
fn the_latency_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/latency.rs",
        "formal/verus/src/latency.rs",
    )
}

#[test]
fn the_batch_wait_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/batch_wait.rs",
        "formal/verus/src/batch_wait.rs",
    )
}

#[test]
fn the_recall_window_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/recall_window.rs",
        "formal/verus/src/recall_window.rs",
    )
}

#[test]
fn the_as_of_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/as_of.rs",
        "formal/verus/src/as_of.rs",
    )
}

#[test]
fn the_memory_room_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/memory_room.rs",
        "formal/verus/src/memory_room.rs",
    )
}

#[test]
fn the_entity_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/entity.rs",
        "formal/verus/src/entity.rs",
    )
}

#[test]
fn the_fact_key_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/fact_key.rs",
        "formal/verus/src/fact_key.rs",
    )
}

#[test]
fn the_run_key_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/run_key.rs",
        "formal/verus/src/run_key.rs",
    )
}

#[test]
fn the_ahead_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/ahead.rs",
        "formal/verus/src/ahead.rs",
    )
}

#[test]
fn the_slot_watch_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/slot_watch.rs",
        "formal/verus/src/slot_watch.rs",
    )
}

#[test]
fn the_sprite_hold_proof_covers_the_shipped_kernels() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/sprite_hold.rs",
        "formal/verus/src/sprite_hold.rs",
    )
}

#[test]
fn the_resend_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/resend.rs",
        "formal/verus/src/resend.rs",
    )
}

#[test]
fn the_recount_proof_covers_the_shipped_kernels() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/recount.rs",
        "formal/verus/src/recount.rs",
    )
}

#[test]
fn the_explore_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/explore.rs",
        "formal/verus/src/explore.rs",
    )
}

#[test]
fn the_projection_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/projection.rs",
        "formal/verus/src/projection.rs",
    )
}

#[test]
fn the_find_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/find.rs",
        "formal/verus/src/find.rs",
    )
}

#[test]
fn the_lately_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/lately.rs",
        "formal/verus/src/lately.rs",
    )
}

#[test]
fn the_catalog_proof_covers_the_shipped_kernels() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/catalog.rs",
        "formal/verus/src/catalog.rs",
    )
}

#[test]
fn the_metaskill_gate_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/metaskill_gate.rs",
        "formal/verus/src/metaskill_gate.rs",
    )
}

#[test]
fn the_skill_gate_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/skill_gate.rs",
        "formal/verus/src/skill_gate.rs",
    )
}

#[test]
fn the_gate_proof_covers_the_shipped_kernels() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/gate.rs",
        "formal/verus/src/gate.rs",
    )
}

#[test]
fn the_ics_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/ics.rs",
        "formal/verus/src/ics.rs",
    )
}

#[test]
fn the_hold_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/held.rs",
        "formal/verus/src/held.rs",
    )
}

#[test]
fn the_conflict_gate_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/conflict.rs",
        "formal/verus/src/conflict_gate.rs",
    )
}

#[test]
fn the_prompt_gate_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/prompt_gate.rs",
        "formal/verus/src/prompt_gate.rs",
    )
}

#[test]
fn the_diary_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/diary.rs",
        "formal/verus/src/diary.rs",
    )
}

#[test]
fn the_build_sweep_proof_covers_the_shipped_kernels() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/build_sweep.rs",
        "formal/verus/src/build_sweep.rs",
    )
}

#[test]
fn the_vet_verdict_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/vet_verdict.rs",
        "formal/verus/src/vet_verdict.rs",
    )
}

#[test]
fn the_skill_chain_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/skill_chain.rs",
        "formal/verus/src/skill_chain.rs",
    )
}

#[test]
fn the_rhythm_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/rhythm.rs",
        "formal/verus/src/rhythm.rs",
    )
}

#[test]
fn the_brief_wait_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/brief_wait.rs",
        "formal/verus/src/brief_wait.rs",
    )
}

#[test]
fn the_goal_check_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-stores/src/plans.rs",
        "formal/verus/src/goal_check.rs",
    )
}

#[test]
fn the_folder_path_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/folder_path.rs",
        "formal/verus/src/folder_path.rs",
    )
}

#[test]
fn the_shadow_load_proof_covers_the_shipped_share() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/reversibility.rs",
        "formal/verus/src/shadow_load.rs",
    )
}

#[test]
fn the_shelf_proof_covers_the_shipped_standing() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/shelf.rs",
        "formal/verus/src/shelf.rs",
    )
}

#[test]
fn the_tag_end_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/tag_end.rs",
        "formal/verus/src/tag_end.rs",
    )
}

#[test]
fn the_byte_cut_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/byte_cut.rs",
        "formal/verus/src/byte_cut.rs",
    )
}

#[test]
fn the_sources_proof_covers_the_shipped_verdict() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/sources.rs",
        "formal/verus/src/sources.rs",
    )
}

#[test]
fn the_edit_attempt_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/edit_attempt.rs",
        "formal/verus/src/edit_attempt.rs",
    )
}

#[test]
fn the_list_marker_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/list_marker.rs",
        "formal/verus/src/list_marker.rs",
    )
}

#[test]
fn the_mutant_gate_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/mutant_gate.rs",
        "formal/verus/src/mutant_gate.rs",
    )
}

#[test]
fn the_news_trim_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-stores/src/seen.rs",
        "formal/verus/src/news_trim.rs",
    )
}

#[test]
fn the_tick_model_proof_covers_the_shipped_kernel() -> TestResult {
    mirrors(
        "crates/littleguy-core/src/tick_model.rs",
        "formal/verus/src/tick_model.rs",
    )
}

/// Fails unless this file checks every proof under `formal/verus/src` that
/// holds a mirror body. A proof that this file leaves out goes unchecked.
#[test]
fn every_proof_with_a_mirror_body_is_checked() -> TestResult {
    let this = include_str!("verus_mirror.rs");
    let mut unchecked = Vec::new();
    for entry in std::fs::read_dir(root().join("formal/verus/src"))? {
        let path = entry?.path();
        let text = std::fs::read_to_string(&path)?;
        if !text
            .lines()
            .any(|line| line.trim().starts_with("// mirror-begin"))
        {
            continue;
        }
        let name = format!(
            "\"formal/verus/src/{}\"",
            path.file_name().ok_or("no file name")?.to_string_lossy()
        );
        if !this.contains(&name) {
            unchecked.push(name);
        }
    }
    unchecked.sort();
    assert!(unchecked.is_empty(), "unchecked proofs: {unchecked:?}");
    Ok(())
}
