# Verus proofs

`cargo xtask verus` verifies `src/lib.rs`. Set `VERUS` to a local binary to
skip the download.

| Proof | Mirrors | Property |
|---|---|---|
| `src/addr.rs` `is_public_v4` | `crates/littleguy-core/src/addr.rs` `is_public_v4` | A web tool reaches no private, loopback, link-local or reserved IPv4 address |
| `src/argv.rs` `is_hidden`, `escape`, `surrogates` | `crates/littleguy-core/src/argv.rs` | A code point shows as itself only when it is not a quote, a backslash, an ASCII control, DEL or a character that draws nothing, and the standard library reports it as visible. Each short escape stands for one code point. Each surrogate pair decodes back to its code point |
| `src/compaction.rs` `engine_percent`, `save_turn_fits` | `crates/littleguy-core/src/compaction.rs` | A compaction setting passes only when the smallest request that makes a reset due, the notice and the notes fit under the request cap, with no overflow |
| `src/house_keys.rs` `is_sealable_bytes`, `source` | `crates/littleguy-core/src/house_keys.rs` | No variable of the key ring is ever sealed, and a sealed value wins over the environment |
| `src/patch_path.rs` `is_patch_path_bytes` | `crates/littleguy-core/src/patch_path.rs` | A patch path is relative, never names a `.` or `..` segment, and never writes under `.github/` or a `.git` folder |
| `src/route.rs` `decide` | `crates/littleguy-core/src/route.rs` `decide` | Only an allowed sender on an enabled channel reaches an agent |
| `src/script_name.rs` `is_script_name_bytes` | `crates/littleguy-core/src/script_name.rs` | A saved script name is one plain file name in the scripts folder: no `/`, no `.`, no `\`, no control byte, and no leading `-` |
| `src/tenant_name.rs` `is_tenant_name_bytes`, two lemmas | `crates/littleguy-core/src/tenant_name.rs` | A tenant name holds no `/` and no `.`. So the database of one owner is never the runtime of an owner. Two names never share a file |

The test `verus_mirror` in `littleguy-core` fails when a mirrored body drifts
from its Rust source.
