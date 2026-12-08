# `cargo xtask`

| Command | What it runs |
|---|---|
| `cargo xtask fmt` | `cargo fmt --all --check` |
| `cargo xtask clippy` | `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` |
| `cargo xtask test` | `cargo test --workspace --all-features --locked`, with `LG_SQL_STRICT=1`: a query plan that scans a growing table fails the test that runs it (ADR sql-profiling). |
| `cargo xtask features` | For each crate with features: clippy on every target with no features, with each feature alone and with all features, warnings denied. Then its tests with no features. |
| `cargo xtask feature-docs [--write]` | Renders the tables of [`features.md`](features.md) from the manifests, and fails when the file differs. `--write` updates the file. |
| `cargo xtask config-schema [--write]` | Runs the test that compares [`config/lg-config.schema.json`](config/lg-config.schema.json) with the config types, and fails when the file differs. `--write` renders the file again. `cargo xtask test` runs the same check. |
| `cargo xtask ci` | `fmt`, then `feature-docs`, then the roadmap check, then `clippy`, then `test`. Run it before each push. |
| `cargo xtask roadmap` | Checks each entry in `docs/roadmap/`, its links and the ADR names, then prints the roadmap table. A test runs the same check. |
| `cargo xtask dist` | Builds the release `lg` with every integration (`--features full`) for `x86_64-unknown-linux-gnu` into `dist/lg-x86_64-unknown-linux-gnu`, with its SHA-256 in `dist/lg-x86_64-unknown-linux-gnu.sha256`. The release workflow publishes both, and `dist/lg-config.schema.json` beside them. |
| `cargo xtask coverage [--fail-under N]` | `cargo llvm-cov` with all features over every crate except `xtask`. Fails under N% lines, 85 by default. |
| `cargo xtask container` | Builds the image of `compose.yaml` and runs the namespace step of a `run_code` call in the `lg` service, as its own compose project. Fails when the container cannot run code. Needs docker; CI does not run it. |
| `cargo xtask profile bench [--tool dhat] [--tool memcheck] [--save-baseline NAME] [--baseline NAME] [--fail-over PCT] [FILTER]` | `cargo bench` over every bench target under gungraun: callgrind counts for each bench, and DHAT or memcheck on request. Needs valgrind and the `gungraun-runner` of the locked version. Profiles land in `target/gungraun/`. See [`profiling.md`](profiling.md). CI does not run it. |
| `cargo xtask profile daemon [--tool callgrind\|dhat\|memcheck] [--messages N]` | Builds `lg` in the `profiling` profile, runs `lg serve` under the tool with an offline model, sends N messages through `lg chat`, stops it, and writes the profile and a summary to `target/profile/`. CI does not run it. |
| `cargo xtask profile sql [--turns N] [--write FILE] [--answers FILE]` | Builds `lg` in the `profiling` profile and runs `lg serve` with the offline model and no valgrind. It fills a history of N turns in skewed conversations through `lg chat` and `lg new`, lists the past conversations and opens four of them. It reports the SQLite counters of each phase per statement (runs, VM steps, full-scan steps, sorts, automatic-index rows), the plans and the hold of each call site, to `target/profile/sql.N.md`. `--answers` writes every opened conversation, to compare a change. CI does not run it. |
| `cargo xtask onramp [--runs N]` | The clean-room run of the first-run journey. It runs the `sh` block under `## Try it` in the README line by line, as written, from a fresh data and config home, and checks the output that the block shows. Then it copies `lg.toml.example` into the config home, as its header says, and runs the block again. Each step, exit code and time goes to `target/onramp/onramp.log`, and a table counts the steps, failures and seconds of each run. It fails when a step fails. CI does not run it. |
| `cargo xtask verus` | Downloads the pinned Verus release, checks its SHA-256, and verifies `formal/verus`. Set `VERUS` to use a local binary. |
