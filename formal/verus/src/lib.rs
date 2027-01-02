//! Verus proofs of the littleguy kernels.
//!
//! `cargo xtask verus` verifies this crate. Each proved function mirrors a
//! function in the Rust source. The guard test `verus_mirror` in
//! `littleguy-core` checks that the mirrored bodies match.

use vstd::prelude::*;

pub mod acp_load;
pub mod addr;
pub mod ahead;
pub mod answer_retry;
pub mod argv;
pub mod build_sweep;
pub mod busy_drive;
pub mod as_of;
pub mod awake_limit;
pub mod batch_wait;
pub mod branch_topic;
pub mod brief_wait;
pub mod byte_cut;
pub mod call_answer;
pub mod call_purpose;
pub mod catalog;
pub mod change_review;
pub mod changes;
pub mod code_text;
pub mod colleague;
pub mod compaction;
pub mod conflict_gate;
pub mod diary;
pub mod discard_undo;
pub mod early_stop;
pub mod edit_attempt;
pub mod entity;
pub mod explore;
pub mod fact_key;
pub mod find;
pub mod folder_path;
pub mod gate;
pub mod goal_check;
pub mod grant_reach;
pub mod held;
pub mod house_keys;
pub mod ics;
pub mod lately;
pub mod latency;
pub mod list_marker;
pub mod lost_workspace;
pub mod memory_room;
pub mod memory_ship;
pub mod news_trim;
pub mod no_change;
pub mod note_name;
pub mod note_undo;
pub mod op_plan;
pub mod pairing;
pub mod patch_path;
pub mod permissions;
pub mod plan_undo;
pub mod projection;
pub mod quiet;
pub mod real_gate;
pub mod reflex_verdict;
pub mod recall_window;
pub mod reembed;
pub mod ref_clash;
pub mod reflex;
pub mod request_size;
pub mod resend;
pub mod rhythm;
pub mod route;
pub mod run_key;
pub mod scope_rebuild;
pub mod shadow_load;
pub mod shelf;
pub mod script_name;
pub mod secret_scan;
pub mod project_sprite;
pub mod prompt_gate;
pub mod provider_path;
pub mod skill_chain;
pub mod metaskill_gate;
pub mod mutant_gate;
pub mod skill_gate;
pub mod slot_watch;
pub mod sources;
pub mod sprite_hold;
pub mod subthread;
pub mod tag_end;
pub mod tenant_name;
pub mod tick_calls;
pub mod thread_message;
pub mod thread_model;
pub mod thread_spend;
pub mod tick_model;
pub mod tick_target;
pub mod undo_reach;
pub mod unread;
pub mod vet_verdict;
pub mod wake_undo;
pub mod window_start;
pub mod workspace_ship;

verus! {

fn main() {
}

} // verus!
