# ADR 0064: code with no network runs unasked

## Status

Accepted, 2026-12-06. It builds the Sprite profile of the zerg fleet
proposals, which Mark approved on 2026-12-04.

## Context

On a Sprite, the Sprite is the sandbox. zerg runs one `lg` on each Sprite,
and the Sprite holds nothing of anyone else. So work whose effects stay on
the Sprite should not ask the owner. Code is the main case. Today each
`run_code` call waits, or waits once the conversation holds outside text
(ADR 0033).

zerg ships no Firecracker image or guest kernel, so on a Sprite the code
runs on the `process` backend. That backend runs the code as a child of the daemon. It gets a new
user namespace and, with no network, a new network namespace. But it sees
the files of the daemon: `lg.db`, `memory.db`, the config and the skills
(ADR 0032). So code that a page steers could rewrite the memory that a later
run reads. That is an effect that outlives the run.

autumn-harvest 0.11 closes that gap. `ExecOptions::fs` can be
`FsIsolation::Pivot`: a new mount namespace with a new root that holds only
an allow list of folders, read-only (autumn-harvest#2697). It works for a
non-root daemon, which is how `lg` runs on a Sprite.

## Decision

- `[sandbox] files = "private"` turns on the pivot for the `process`
  backend. The new root holds the engine list (`/usr`, `/bin`, `/lib` and
  the other system folders, the CA certificates) plus each `read_only`
  folder of the config. The code also gets a work folder and a private
  `/tmp`. `files = "shared"`, the default, keeps the files of the daemon,
  and the daemon warns that it is for development only.
- `read_only` takes absolute paths with no `..`. It needs
  `files = "private"`. The Firecracker backend takes neither key: the
  microVM already has its own root.
- `approve = "local"` is a new mode. With `network = false`, a `run_code`
  call never waits, even after outside text. With the network, the code
  can reach the world, so `"local"` acts as `"auto"`: the reviewer decides,
  and asks the owner when it is unsure.
- The process backend refuses `"local"` without `files = "private"`. The
  check is in the config, so such a config fails at start and at a reload.
- Nothing else changes. A flow rule still holds a call that it matches. An
  unattended run (a heartbeat tick) stays read-only, so it still cannot
  call `run_code`.

## Consequences

- Code that a page steers cannot read the memory, the history or the
  config of the owner, and cannot write any file that outlives its run. It
  can still burn CPU within the limits of the run, and print text that the
  model reads.
- The pivot needs user namespaces on the host. A host without them fails
  each run with the engine error, so the owner sees it at the first call.
  Ubuntu 24.04 refuses them by default through AppArmor. CI turns that off
  with `sysctl`, and `LG_REQUIRE_PRIVATE_FILES` makes the tests fail rather
  than skip. Elsewhere a test skips on such a host.
- zerg can turn this on in its base config for each Sprite. That is a zerg
  change.
