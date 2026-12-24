# ADR: Sandbox toolchains

## Status

Accepted, 2026-12-10. Mark asked to add the Rust toolchain to the default
sandbox that zerg writes for each agent.

It builds on [ADR: Sandbox path and env](sandbox-path-and-env.md).

## Context

[ADR: Sandbox path and env](sandbox-path-and-env.md) gives the owner
`path` and `[sandbox.env]`. With them, a config can carry the setup that
the Rust toolchain of the host needs in a private root. But the recipe
names host paths: the sysroot of the default toolchain, the cargo home
and the ELF loader. These paths change with the host, the user, the
architecture and each `rustup default`.

zerg writes one default sandbox for each agent on each Sprite. zerg
cannot see the paths of a Sprite, and a path that is wrong for one Sprite
breaks each build there. The daemon on the host can find each path at
start.

## Decision

`[sandbox]` takes `toolchains`, a list of toolchain names. `rust` is the
only name today. Each name needs the process backend, since the toolchain
is the toolchain of the host. A Firecracker guest is another machine.

At start, `lg serve` finds each named toolchain on its host once. Each
sandbox runtime (`run_code`, `run_script` and jobs) gets what it found:

1. It looks for `rustc` on its own `PATH`, then in the `bin` folder of
   its cargo home (`CARGO_HOME`, or `.cargo` in `HOME`).
2. It runs `rustc -Clinker-features=-lld --print sysroot` from `/`, with
   `RUSTUP_AUTO_INSTALL=0` and a 30 s limit. An older `rustc` refuses
   the flag. It then runs `rustc --print sysroot`, and adds no flag.
3. It reads the `PT_INTERP` path of `<sysroot>/bin/rustc`: the ELF loader.

Each call then gets:

- `<sysroot>/bin` after the `path` folders of the owner.
- `RUSTC = <sysroot>/bin/rustc`, `RUSTC_WRAPPER = <loader>`,
  `RUSTFLAGS = -Clinker-features=-lld` (when `rustc` takes it), and
  `CARGO_HOME`.
- With `files = "private"`: the sysroot, and `registry`, `git` and the
  config file of the cargo home, read-only.

The owner keeps the last word. A folder of `path` comes first. A variable
of `[sandbox.env]` wins over the variable of a toolchain.

The cargo home enters the root in parts. `credentials.toml` holds the
registry tokens of the owner, and each call can read each read-only path.
`bin` holds the rustup proxies. Cargo looks for a subcommand there before
the `PATH`, and a proxy fails without `/proc`.

A toolchain that is not on the host logs a warning. The daemon starts,
and the other code of the sandbox runs. So zerg can name `rust` for each
agent, and a Sprite with no Rust still serves.

## Consequences

- An owner, or zerg, writes `toolchains = ["rust"]` and no path. The
  `rustup default` of the host picks the toolchain at each start.
- `cargo build`, `cargo run`, `cargo check` and `cargo test --lib --bins
  --tests` work offline in a private root, with the crates that the host
  holds.
- `cargo clippy`, `cargo fmt`, `rustdoc` and doc tests still need `/proc`
  (autumn-harvest #3082). Clippy runs as
  `RUSTC_WORKSPACE_WRAPPER="$(dirname "$RUSTC")/clippy-driver" cargo check`.
- A new toolchain on the host reaches the sandbox at the next start.
  A reload keeps the toolchains of the start, as it keeps all of
  `[sandbox]` (ADR 0018). When the host gives a different toolchain, the
  reload names `sandbox.toolchains` as a part that waits for the next
  start (issue #268). The reload compares only the sysroot. It runs
  `rustc --print sysroot` once for each named toolchain, with a 5 s
  limit. A `rustc` that does not answer in time counts as gone.
- The probe runs from `/`, so a `rust-toolchain.toml` of a project does not
  pick the toolchain. At start, `lg serve` reads the toolchain file of each
  `read_only` project, and logs a warning when it names another toolchain
  than the sandbox has (issue #269). It never runs `rustc` in the project:
  a toolchain file can name a `path`, so that probe could run a program of
  the project outside the sandbox.
- A new toolchain name is a new arm of `Toolchain` and of the finder in
  `crates/littleguy/src/sandbox/toolchain.rs`.
