# The Freehand comparison

Three arms on the same coding tasks, one run per model
([ADR: a harness that decides less](../../adr/a-harness-that-decides-less.md)):

| Arm | File | What it is |
| --- | --- | --- |
| `base` | `everyday.toml` | `lg` as it comes |
| `bare` | `bare.toml` | `lg` with one tool and a short prompt |
| `freehand` | `freehand.toml` | Freehand itself |

It needs Docker, a Linux `lg` (glibc 2.34 or later in each task image) and
Harbor with Freehand beside it:

```sh
uv tool install harbor --with git+https://github.com/microsoft/FreeHand
harbor datasets download terminal-bench/terminal-bench@4.1.0 -o tasks
```

Check each task on the machine of the run first, with its known-good
solution. It costs nothing. Leave out a task that does not pass: it would
fail every arm for a reason that is not the arm. On a four-core cloud
machine these six passed on 2026-12-27: `data-anonymization`,
`mvcc-lsm-compaction`, `photonic-waveguide-routing`,
`session-window-debug`, `telecom-entity-resolution` and
`vf2-speedup-networkx`.

```sh
harbor run -p tasks/terminal-bench -i photonic-waveguide-routing -a oracle
```

Without `--yes`, the command prints the estimate and stops:

```sh
export OPENROUTER_API_KEY=...   # a key with a credit limit
F=docs/harness-ablations/freehand
cargo xtask harness-ablation \
  --tasks tasks/terminal-bench --task photonic-waveguide-routing \
  --config $F/everyday.toml --variant bare=$F/bare.toml \
  --rival freehand=$F/freehand.toml --lg ./lg-x86_64-unknown-linux-gnu \
  --model gpt-6.3-astra --price-in 8 --price-cached 0.4 --price-out 40 \
  -- -m openrouter/openai/gpt-6.3-astra \
  --ak effort=high --ak timeout_sec=7000 --agent-timeout-multiplier 0.25 \
  --ae 'OPENROUTER_API_KEY=${OPENROUTER_API_KEY}'
```

Write the key as `${OPENROUTER_API_KEY}` in single quotes. Harbor then fills
it in, and it stays out of the command that xtask prints. Freehand ignores
`effort` and runs at `high`. `timeout_sec` ends an `lg` task before Harbor
does, so its trajectory and its cost survive.
