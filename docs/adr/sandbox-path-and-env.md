# ADR: Sandbox path and env

## Status

Accepted, 2026-12-10. Mark asked to mount the rustup toolchain of the
Sprite in the sandbox, then asked for a setting that carries the setup.

It builds on [ADR: Code with no network runs unasked](0064-code-with-no-network-runs-unasked.md)
and [ADR: Background jobs](background-jobs.md).

## Context

With `files = "private"`, `read_only` mounts host folders in the new root
of each call. A Coding agent can then read the toolchain of the Sprite.
A test on littleguy's own job runtime mounted `~/.rustup`, `~/.cargo` and
a project read-only, and `cargo build --offline` built and ran a crate
with a dependency.

The code still needs a setup before each build. The engine gives each
call a fixed `PATH` (`/usr/local/bin:/usr/bin:/bin`) and `HOME` in the
work folder. The new root also has no `/proc`. Three parts of the Rust
toolchain need `/proc/self/exe`:

- The rustup proxies in `~/.cargo/bin` find their toolchain with it.
- The loader expands `$ORIGIN` in the run path of `rustc` with it, so
  `rustc` does not find `librustc_driver`.
- The `lld` wrapper of the toolchain finds itself with it.

A script can set `PATH` and `LD_LIBRARY_PATH` itself, but an agent must
remember to. A call cannot set either one: the engine refuses `PATH` and
each `LD_*` name in the env of a call, and again in the plan of each run.

## Decision

`[sandbox]` takes two keys of the owner:

- `path`: absolute folders that come before the engine `PATH` of each
  call.
- `[sandbox.env]`: variables that each call gets. A variable that the call
  sets itself wins.

They apply to `run_code`, `run_script` and each job. littleguy sets
`path` in the policy. It adds `env` to the plan of each run in a backend
wrapper, after the engine checked the call. So the env of the owner never
counts against the env limits of the call. The wrapper takes the bytes of
the owner env off the exec capacity of the backend, so the engine still
refuses a policy whose largest run does not fit.

The config check refuses each name that the engine refuses in a plan:
the executor names (`HOME`, `PATH`, `PWD`, `TMPDIR`, `LANG`), the
`HARVEST_` prefix and the loader names (`LD_*`, `DYLD_*`). A test keeps
the check equal to the engine check. So a config that `lg serve` takes
never fails each run later.

A Rust build needs no loader variable. When the loader runs a program
that it gets by path, it takes `$ORIGIN` from that path, not from
`/proc`. So `RUSTC_WRAPPER` names the loader, and `RUSTC` names `rustc`
by path:

```toml
[sandbox]
backend = "process"
files = "private"
read_only = [
  "/home/sprite/.rustup",
  "/home/sprite/.cargo/registry",
  "/home/sprite/.cargo/git",
]
path = ["/home/sprite/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin"]

[sandbox.env]
CARGO_HOME = "/home/sprite/.cargo"
RUSTC = "/home/sprite/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin/rustc"
RUSTC_WRAPPER = "/lib64/ld-linux-x86-64.so.2"
RUSTFLAGS = "-Clinker-features=-lld"
```

`CARGO_HOME` can stay read-only for an offline build of crates that the
Sprite already holds. `RUSTFLAGS` links with the system `cc`.

The recipe mounts `registry` and `git` of the cargo home, not the whole
folder. `credentials.toml` holds the registry tokens of the owner, and
each call can read each `read_only` path. The rustup proxies in
`.cargo/bin` also stay out: cargo looks for a subcommand there before the
`PATH`, and a proxy fails without `/proc`.

## Consequences

- An agent runs `cargo build --offline` and `cargo test --offline` with
  no setup in its script.
- `rustdoc`, `cargo clippy` and `cargo fmt` still need `/proc`, so they
  and doc tests fail in the new root. Clippy runs as
  `RUSTC_WORKSPACE_WRAPPER="$(dirname "$RUSTC")/clippy-driver" cargo check`. A `/proc` in the new root fixes
  them and the rustup proxies. That is an engine change:
  autumn-harvest #3082.
- The owner env is trusted text of the owner, like the rest of the
  config. It is not a secret store: each call can read it.
- A change to `path` or `env` needs a restart, like the rest of
  `[sandbox]`.
