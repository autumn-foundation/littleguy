# PROSPECT APPARATUS. NON-PRODUCTION. NEVER MERGE.

# ⛏️ Prospect: can `lg` ship as a static musl binary? (pursue: 0.99x glibc instructions vs 1.25x line)

## 🎯 Question

Does `lg` with `full` build as a fully static `x86_64-unknown-linux-musl`
binary, run `lg run` in a root with no C library, and cost at most 1.25x
the instructions of the glibc build? It feeds the roadmap line of
`the-harness-leaderboard` ("built as a static musl binary so that any task
image runs it whatever its libc"). Decider: Mark.

## ⚖️ Pre-registration

[PREREGISTRATION.md](PREREGISTRATION.md), commit 81e71ee, pushed before the
first musl build (09:10 UTC 2026-12-14; first musl build began after it). Lines unchanged since.

## 🔍 Prior art

No musl work in the repo, issues or PRs. `DIST_TARGET` is glibc. Bolt #314
and ADR `lg-allocates-with-mimalloc`: mimalloc is on in both arms, so the
musl allocator is not under test. No earlier Prospect ledger.

## 🧪 Apparatus

- `cargo xtask profile daemon --lg <prebuilt>` (8-line xtask patch, this
  branch): the Bolt daemon workload, run on a binary built elsewhere.
- Musl build: `cargo zigbuild` (zig 0.17.1 from PyPI `ziglang`,
  cargo-zigbuild 0.25.0) with `CC_x86_64_unknown_linux_musl=musl-gcc`
  (Ubuntu `musl-tools` 1.2.4) and
  `CXXFLAGS_x86_64_unknown_linux_musl=-I<dir of unistd.h shim>`.
- Empty roots with `unshare -Urm --root`.

### Stubs list (every shortcut, each one scopes the result)

1. **zig for C++ and the link.** Ubuntu has no musl g++. usearch (C++,
   under aletheiadb, in `default`) needs one. zig ships libc++ for musl.
2. **musl-gcc for C, not zig cc.** numkong 7.8.7 dynamic dispatch fails
   under clang (`_mm_popcnt_u64` needs `popcnt` in a function built
   without it); it builds under gcc, as in the glibc control.
3. **`unistd.h` shim** ([unistd.h](unistd.h)). numkong 7.8.7
   `capabilities.h` declares `extern "C" long syscall(long, ...) noexcept`
   (it assumes glibc). musl declares it without `noexcept`; clang refuses
   the mismatch. The shim hides the musl name in C++ only. This is a
   numkong bug; no crate source changed.
4. Profiling profile (release + line tables), not the release profile,
   for callgrind. The release build of each arm was not measured.
5. Offline model and a fake OpenAI server on 127.0.0.1; no real meter, no
   HTTPS to a real host.
6. One machine class (4-core Xeon 2.1 GHz). Callgrind counts instructions,
   not cache misses or syscalls; it hides SHA-NI.

## 📊 Assay

**A, build: pass (with stubs 1-3).** Attempts, all logged:
plain cargo + musl-gcc: fails, no `x86_64-linux-musl-g++` (link-cplusplus).
zigbuild: fails in numkong (clang popcnt). zigbuild + musl-gcc for C: fails
in usearch (numkong syscall noexcept). + shim: builds, 9m56s on 4 cores.
`full` only; `default` holds the same C++ code (aletheiadb) so it needs
the same toolchain.

**B, static and bare: pass.** `file`: "statically linked" (no
interpreter); `ldd`: not a dynamic executable. Release binary 103 MB
stripped. In an empty root (only `/lg`, `/cfg/lg.toml`, `/tmp`, `/app`,
`/logs`): `lg --version` exit 0; `lg run --model offline` of the README
leaderboard config exit 0, ATIF trajectory written.

**C, cost: pass.** `cargo xtask profile daemon --messages 45`, callgrind,
`full`, mimalloc on.

| Run | Total Ir | Ticks x Ir each | Ir without ticks |
|---|---|---|---|
| glibc 1 | 2,069,409,597 | 29 x 2,652,608 | 1,992,483,965 |
| glibc 2 | 2,079,223,849 | 33 x 2,644,661 | 1,991,950,036 |
| musl 1 | 2,057,350,221 | 19 x 2,552,033 | 2,008,861,594 |
| musl 2 | 2,054,810,784 | 18 x 2,525,540 | 2,009,351,064 |

Musl / glibc total: **0.991x** (line 1.25x). Without the one-second
ticks, whose count follows wall time: 1.008x. The one visible cost:
`memcpy` is 107M Ir (zig compiler_rt) against 80M (glibc
`__memcpy_avx_unaligned_erms`). Under valgrind the musl daemon finished
45 messages in 22.4-22.8 s against 38.3-41.0 s for glibc; valgrind wall
time is not a native measurement.

**Worst-case probes (not part of the line).**

- **No CA bundle in the image: `lg run` with any remote model panics, in
  both arms.** `littleguy-models/src/http.rs:16`
  `builder().build().unwrap_or_default()` falls back to
  `reqwest::Client::default()`, which panics on the same missing roots.
  Same with plain `http://`. With `/etc/ssl/certs/ca-certificates.crt`
  copied in, the musl run to the fake model passes. The glibc control in a
  root with `/lib` but no `/etc/ssl` panics the same way. So a static
  binary alone does not make "any task image" true: the TLS roots come
  from the image (rustls-platform-verifier).
- **`localhost` with no `/etc/hosts`:** fails after 4 attempts (54 s);
  `127.0.0.1` works. Task images have `/etc/hosts`; on a normal host the
  musl `lg` resolved `localhost` and ran `run_code` (sh) fine.

## 🏁 Verdict

**Pursue.** A, B and C all hold against the pre-registered lines; the
number that carries it is 0.99x the glibc instructions against a 1.25x
kill line. The roadmap line stands, with one correction: the "any task
image" promise also needs bundled TLS roots (or a clear error), because
the CA panic is libc-independent.

## 💰 Cost to productionize

1. `cargo xtask dist --target x86_64-unknown-linux-musl` (or a sibling
   command): zigbuild, musl-gcc for C, the shim header kept in `xtask/`.
   About a day. Gate: Ballast (zig and cargo-zigbuild become build
   tools; pin both).
2. CI job for the musl release build (~10 min on 4 cores, cold) and an
   empty-root smoke test of `lg run --model offline` as an xtask command.
   Half a day.
3. Fix the CA panic: drop `unwrap_or_default`, fall back to
   `webpki-roots` (reqwest feature) or fail with a clear error. Half a
   day plus a test. Gates: Warden (bundled roots vs platform verifier),
   Ballast.
4. Report the numkong `syscall noexcept` bug upstream (outside the
   project: ask Mark first) and drop the shim when a fixed numkong lands.
5. The release `lg` is 103 MB stripped; check the leaderboard image size
   budget, if it has one.

## 🔬 Reproduce

```
rustup target add x86_64-unknown-linux-musl
apt-get install -y musl-tools
pip install ziglang==0.17.1 && cargo install cargo-zigbuild --locked
mkdir -p /opt/assay-shim && cp assay/musl-static/unistd.h /opt/assay-shim/
CC_x86_64_unknown_linux_musl=musl-gcc CXXFLAGS_x86_64_unknown_linux_musl=-I/opt/assay-shim \
  cargo zigbuild --release --locked -p littleguy --bin lg --features full --target x86_64-unknown-linux-musl
# B: copy target/x86_64-unknown-linux-musl/release/lg and the README
# leaderboard config into an empty dir R, then
echo task | env -i HOME=/tmp unshare -Urm --root=$R /lg run --config /cfg/lg.toml --model offline --db /tmp/lg.db --trajectory /logs/t.json -
# C: build both arms in the profiling profile (same env for musl), then
cargo xtask profile daemon --messages 45 --lg <arm binary>   # twice per arm
```

Truncated callgrind summaries of all four runs: [runs/](runs/).
