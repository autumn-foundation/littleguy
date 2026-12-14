# PROSPECT APPARATUS. NON-PRODUCTION. NEVER MERGE.

This branch holds a Prospect assay. Nothing here ships. The report goes to
the assay ledger in project memory; the branch is archived after the verdict.

# Assay: can `lg` ship as a static musl binary?

Pre-registered 2026-12-14, before any musl build or measurement.

## Question (falsifiable)

On the pinned toolchain (Rust 1.99.1) and the locked dependencies of `main`
at 64e6c48, does `lg` with the release features (`full`) build for
`x86_64-unknown-linux-musl` as a fully static binary, run a task with
`lg run` in a root that holds no C library, and cost no more than 25%
more CPU instructions than the glibc release on the same daemon workload?

## Decision that consumes the answer

- Roadmap entry `the-harness-leaderboard` says the submission is "built as
  a static musl binary so that any task image runs it whatever its libc".
  Nothing has tested that line.
- Decider: Mark.
- Yes: keep the line; the release work adds a musl target to `cargo xtask
  dist` (cost from the stubs list).
- No: change the entry before the release work starts (a glibc build on an
  old baseline, a feature-reduced musl build, or ship the leaderboard
  without the static promise), with the failing part named.

## Criteria (fixed now; they do not move after data exists)

All three must hold for **pursue**:

- **A, build.** `cargo build --release --locked -p littleguy --bin lg
  --features full --target x86_64-unknown-linux-musl` succeeds. Allowed:
  installing the rust-std of the target and a musl C toolchain, and target
  build settings (env or `.cargo/config.toml` entries). Not allowed: a
  change to crate source or dropping any feature of `full`. The default
  features are built and reported too, but `full` carries the verdict
  (`cargo xtask dist` ships `full`).
- **B, static and runs bare.** `file` calls it statically linked (static or
  static-pie, no interpreter). Inside an empty root (`unshare -Urm
  --root=<dir>`; the dir holds only the binary, the config, `/tmp` and the
  task folder; no `/lib`, no `/etc`): `lg --version` exits 0, and `lg run
  --model offline` of the README leaderboard config (work_dir moved into
  the root) exits 0 and writes its trajectory file.
- **C, cost.** The daemon workload of `cargo xtask profile daemon`
  (callgrind, offline model, 45 messages, idle 0) on the musl `full`
  binary uses at most 1.25x the total instructions (Ir) of the glibc
  `full` binary built with the same profile and features. Callgrind
  counts are deterministic; one run each, a second run of each to show
  the spread.

**Kill:** A or B fails and no allowed setting fixes it within the time box,
or C is above 1.25x.

**Undetermined:** the time box ends before A, B and C are measured.

## Conditions

4-core Intel Xeon 2.1 GHz cloud container, 15 GB RAM, Linux user
namespaces on, Rust 1.99.1, valgrind from the distro. Offline model only.
`mimalloc` stays on in both arms, as in the release.

## Control

The glibc build (`x86_64-unknown-linux-gnu`, the current `DIST_TARGET`)
under the same harness, the same features, the same profile.

## Riskiest assumption, tested first

The C code under `full` cross-compiles and links statically for musl:
aws-lc-sys (cmake), pq-sys bundled (pq-src), libsqlite3-sys bundled,
zstd-sys, libmimalloc-sys. A runs first.

## Worst-case probes (reported, not part of the line)

- A model call from the empty root over HTTP to a fake OpenAI-compatible
  server on 127.0.0.1, and the same with the name `localhost` (musl reads
  `/etc/hosts`; the empty root has none).
- Name the TLS root source the binary uses (platform verifier or bundled
  roots): a task image without `ca-certificates` matters for HTTPS to the
  meter, whatever the libc.

## Time box and budget

This run (one working day at most). Model spend: $0. No real channel,
inbox, Sprite or fleet database.

## Prior art checked

- Repo: no mention of musl outside the roadmap line; `DIST_TARGET` is
  `x86_64-unknown-linux-gnu`; ADR `lg-allocates-with-mimalloc` and Bolt
  #314 (glibc malloc was 35% of daemon instructions) mean the musl
  allocator is not under test while mimalloc is on.
- GitHub search of issues and PRs for "musl", "static binary",
  "leaderboard": only #266 (the headless run) and #314; neither tests musl.
- Project memory: no earlier Prospect run, no assay ledger yet.
