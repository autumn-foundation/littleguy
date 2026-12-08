# Verus proofs

`cargo xtask verus` verifies `src/lib.rs`. Set `VERUS` to a local binary to
skip the download.

| Proof | Mirrors | Property |
|---|---|---|
| `src/addr.rs` `is_public_v4` | `crates/littleguy-core/src/addr.rs` `is_public_v4` | A web tool reaches no private, loopback, link-local or reserved IPv4 address |
| `src/ahead.rs` `minutes_until`, `in_window`, `beat_spends` | `crates/littleguy-core/src/ahead.rs` | The look-ahead list counts the minutes to a wake rounded up, never more than one minute over, and never overflows. A wake that has come stays in the window. A heartbeat spends a model call only when a goal check is due by then, or an idea waits and the heartbeat researches |
| `src/argv.rs` `is_hidden`, `escape`, `surrogates` | `crates/littleguy-core/src/argv.rs` | A code point shows as itself only when it is not a quote, a backslash, an ASCII control, DEL or a character that draws nothing, and the standard library reports it as visible. Each short escape stands for one code point. Each surrogate pair decodes back to its code point |
| `src/as_of.rs` `held`, four lemmas | `crates/littleguy-core/src/as_of.rs` `held` | No fact is held at or after its end. A dated fact is held from its add time. A fact that the move from `memory.db` wrote has no add time, and an as-of before the move finds it. A fact is held with no gap. The mark never hides a fact |
| `src/code_text.rs` `marks` | `crates/littleguy-core/src/code_text.rs` `marks` | The kernel marks a code point of script code as `<U+XXXX>` unless it is a tab, a line feed, a visible quote or backslash, or a code point that the run log shows plain. So each other control and each character that draws nothing is a mark |
| `src/colleague.rs` `is_colleague_id_bytes`, `verdict` | `crates/littleguy-core/src/colleague.rs` | A colleague id holds no `]`, no space and no control byte, so it cannot close its frame. After a colleague's message, a call that does more than read never runs unasked: the owner approves it, or it does not run |
| `src/compaction.rs` `engine_percent`, `save_turn_fits` | `crates/littleguy-core/src/compaction.rs` | A compaction setting passes only when the smallest request that makes a reset due, the notice and the notes fit under the request cap, with no overflow |
| `src/latency.rs` `reach`, `sum_from`, `rank` | `crates/littleguy-core/src/latency.rs` | A percentile of the memory health is the first bucket where the running count reaches its share, and the bucket before it falls short. A counted call always has a bucket. The sums never overflow |
| `src/memory_room.rs` `needs_room`, `context_chars`, `target_chars`, `room_target`, `lemma_room_grows` | `crates/littleguy-core/src/memory_room.rs` | An empty memory block never needs room. A block needs room at 90% of its size, or past a tenth of a known context, with no overflow. More use never needs less room. The context never passes the request cap, and a clean-up never aims past the size of the block. A block at the target needs no room for a known context |
| `src/house_keys.rs` `is_sealable_bytes`, `source` | `crates/littleguy-core/src/house_keys.rs` | No variable of the key ring is ever sealed, and a sealed value wins over the environment |
| `src/patch_path.rs` `is_patch_path_bytes` | `crates/littleguy-core/src/patch_path.rs` | A patch path is relative, never names a `.` or `..` segment, and never writes under `.github/` or a `.git` folder |
| `src/recall_window.rs` `fits` | `crates/littleguy-core/src/recall_window.rs` `fits` | A recall with no time keeps each node, the ended ones too. A search of now keeps only the nodes that did not end. A search of a past time keeps exactly the nodes alive then |
| `src/reembed.rs` `step`, `may_switch`, `same_from`, `lemma_the_switch_ends` | `crates/littleguy-core/src/reembed.rs` | No step of a move to new embeddings loses the last whole copy of the memory. Before the check, no step renames the memory. The switch ends in three steps. The copy becomes the memory only when every label keeps its count and digest |
| `src/route.rs` `decide` | `crates/littleguy-core/src/route.rs` `decide` | Only an allowed sender on an enabled channel reaches an agent |
| `src/run_key.rs` `colon_before`, `all_digits`, `run_at`, `run_len_bytes`, three lemmas | `crates/littleguy-core/src/run_key.rs` | The kernel finds the run of each tool call key `<run>:<step>:<call>`, and of no key of another shape. With call ids that hold no `:`, a fact links only to the episode of the run that wrote it |
| `src/script_name.rs` `is_script_name_bytes` | `crates/littleguy-core/src/script_name.rs` | A saved script name is one plain file name in the scripts folder: no `/`, no `.`, no `\`, no control byte, and no leading `-` |
| `src/tenant_name.rs` `is_tenant_name_bytes`, two lemmas | `crates/littleguy-core/src/tenant_name.rs` | A tenant name holds no `/` and no `.`. So the database of one owner is never the runtime of an owner. Two names never share a file |
| `src/unread.rs` `tail_at`, `resume_from`, `resume_at`, `count_on`, `count_from`, `lemma_one_more` | `crates/littleguy-core/src/unread.rs` | The unread point is the last point at or before the seen count where the turns end with the seen prints. A seen turn never counts as news. When no point matches, every turn that stays is new. The count never overflows |

The test `verus_mirror` in `littleguy-core` fails when a mirrored body drifts
from its Rust source.
